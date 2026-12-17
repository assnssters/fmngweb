//! Background WebSocket transports for terminal sessions and remote desktop.

use std::sync::{Arc, Mutex};

use eframe::egui;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc::{self, error::TrySendError};
use tokio::task::JoinHandle;
use winmng_client_core::tungstenite::Message;
use winmng_client_terminal::TerminalAction;
use winmng_client_video::{
    DecoderPreference, FrameMetadata, RenderedFrame, VideoCodec, VideoDecoder, VideoPacket,
};

use crate::network::{Client, encode_query};

#[cfg(target_os = "android")]
#[derive(Clone)]
pub struct AndroidVm(Option<Arc<jni::JavaVM>>);

#[cfg(target_os = "android")]
impl AndroidVm {
    pub fn new(java_vm: Option<Arc<jni::JavaVM>>) -> Self {
        Self(java_vm)
    }

    pub fn none() -> Self {
        Self(None)
    }
}

#[cfg(not(target_os = "android"))]
#[derive(Clone)]
pub struct AndroidVm;

#[cfg(not(target_os = "android"))]
impl AndroidVm {
    pub fn none() -> Self {
        Self
    }
}

fn new_decoder(
    preference: DecoderPreference,
    android_vm: &AndroidVm,
) -> Result<VideoDecoder, winmng_client_video::DecodeError> {
    #[cfg(target_os = "android")]
    if let Some(vm) = &android_vm.0 {
        return VideoDecoder::with_android_vm(preference, Arc::clone(vm));
    }
    #[cfg(not(target_os = "android"))]
    let _ = android_vm;
    VideoDecoder::new(preference)
}

pub enum TerminalEvent {
    Output(Vec<u8>),
    Control(Value),
    Status(String),
}

enum TerminalCommand {
    Input(Vec<u8>),
    Text(String),
}

pub struct TerminalStream {
    pub events: mpsc::Receiver<TerminalEvent>,
    commands: mpsc::Sender<TerminalCommand>,
    task: JoinHandle<()>,
}

impl TerminalStream {
    pub fn connect(
        runtime: &tokio::runtime::Runtime,
        client: Arc<Client>,
        session_id: String,
        ctx: egui::Context,
    ) -> Self {
        let (event_tx, events) = mpsc::channel(256);
        let (command_tx, mut commands) = mpsc::channel::<TerminalCommand>(256);
        let task = runtime.spawn(async move {
            let path = format!(
                "/ws/shell?sid={}&output_ack=true&control=true",
                encode_query(&session_id)
            );
            let _ = event_tx
                .send(TerminalEvent::Status("Connecting terminal…".into()))
                .await;
            let socket = match client.websocket(&path).await {
                Ok(socket) => socket,
                Err(error) => {
                    let _ = event_tx
                        .send(TerminalEvent::Status(format!("Terminal connection failed: {error}")))
                        .await;
                    return;
                }
            };
            let _ = event_tx
                .send(TerminalEvent::Status("Terminal connected".into()))
                .await;
            let (mut sender, mut receiver) = socket.split();
            loop {
                tokio::select! {
                    command = commands.recv() => match command {
                        Some(TerminalCommand::Input(bytes)) => {
                            let message = match String::from_utf8(bytes) {
                                Ok(text) => Message::Text(text.into()),
                                Err(error) => Message::Binary(error.into_bytes().into()),
                            };
                            if sender.send(message).await.is_err() { break; }
                        }
                        Some(TerminalCommand::Text(text)) => {
                            if sender.send(Message::Text(text.into())).await.is_err() { break; }
                        }
                        None => {
                            let _ = sender.send(Message::Close(None)).await;
                            break;
                        }
                    },
                    message = receiver.next() => match message {
                        Some(Ok(Message::Text(text))) => {
                            let bytes = text.as_bytes().to_vec();
                            let length = bytes.len();
                            if event_tx.send(TerminalEvent::Output(bytes)).await.is_err() { break; }
                            let ack = winmng_client_core::terminal::ack_message(length);
                            if sender.send(Message::Text(ack.into())).await.is_err() { break; }
                            ctx.request_repaint();
                        }
                        Some(Ok(Message::Binary(bytes))) => {
                            if winmng_client_core::terminal::is_output_ack_hello(&bytes) {
                                continue;
                            }
                            if let Some(control) = winmng_client_core::terminal::control_packet(&bytes) {
                                if event_tx.send(TerminalEvent::Control(control)).await.is_err() { break; }
                                ctx.request_repaint();
                            }
                        }
                        Some(Ok(Message::Ping(payload))) => {
                            if sender.send(Message::Pong(payload)).await.is_err() { break; }
                        }
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                            let _ = event_tx.send(TerminalEvent::Status("Terminal disconnected".into())).await;
                            break;
                        }
                        _ => {}
                    }
                }
            }
        });
        Self {
            events,
            commands: command_tx,
            task,
        }
    }

    pub fn send(&self, action: TerminalAction) -> Result<(), String> {
        match action {
            TerminalAction::Input(bytes) => self
                .commands
                .try_send(TerminalCommand::Input(bytes))
                .map_err(|error| match error {
                    TrySendError::Full(_) => "Terminal input queue is full".to_owned(),
                    TrySendError::Closed(_) => "Terminal connection is closed".to_owned(),
                }),
            TerminalAction::Resize { rows, cols } => self
                .commands
                .try_send(TerminalCommand::Text(
                    winmng_client_core::terminal::resize_message(rows, cols),
                ))
                .map_err(|error| match error {
                    TrySendError::Full(_) => "Terminal command queue is full".to_owned(),
                    TrySendError::Closed(_) => "Terminal connection is closed".to_owned(),
                }),
        }
    }

    pub fn control(&self, take: bool) {
        let _ = self.commands.try_send(TerminalCommand::Text(
            winmng_client_core::terminal::control_message(take).to_owned(),
        ));
    }
}

impl Drop for TerminalStream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Bounded shared frame slot between the decode worker and the UI thread.
#[derive(Default)]
struct FrameSlot {
    latest: Mutex<Option<RenderedFrame>>,
}

impl FrameSlot {
    fn publish(&self, frame: RenderedFrame) {
        *self
            .latest
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(frame);
    }

    fn take(&self) -> Option<RenderedFrame> {
        self.latest
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
    }
}

pub struct RemoteStream {
    pub status: mpsc::Receiver<String>,
    frames: Arc<FrameSlot>,
    input: mpsc::Sender<Value>,
    task: JoinHandle<()>,
}

impl RemoteStream {
    pub fn connect(
        runtime: &tokio::runtime::Runtime,
        client: Arc<Client>,
        config: Value,
        decoder_preference: &str,
        android_vm: AndroidVm,
        ctx: egui::Context,
    ) -> Self {
        let (status_tx, status) = mpsc::channel(32);
        let (input_tx, mut input_rx) = mpsc::channel::<Value>(64);
        let (ack_tx, mut ack_rx) = mpsc::channel::<u64>(32);
        let frames = Arc::new(FrameSlot::default());
        let worker_frames = Arc::clone(&frames);
        let decoder_preference = decoder_preference.to_owned();
        let task = runtime.spawn(async move {
            let preference = match decoder_preference.as_str() {
                "cpu" => DecoderPreference::Cpu,
                "gpu" => DecoderPreference::Gpu,
                _ => DecoderPreference::Auto,
            };
            let decoder = match new_decoder(preference, &android_vm) {
                Ok(decoder) => decoder,
                Err(error) => {
                    let _ = status_tx
                        .send(format!("Could not start video decoder: {error}"))
                        .await;
                    return;
                }
            };
            let socket = match client.websocket("/ws/rdp").await {
                Ok(socket) => socket,
                Err(error) => {
                    let _ = status_tx
                        .send(format!("Remote connection failed: {error}"))
                        .await;
                    return;
                }
            };
            let (mut sender, mut receiver) = socket.split();
            let config_text = config.to_string();
            if sender
                .send(Message::Text(config_text.clone().into()))
                .await
                .is_err()
            {
                let _ = status_tx.send("Remote connection closed".into()).await;
                return;
            }
            // Input socket is independent so video backpressure never delays input.
            let input_task = {
                let client = Arc::clone(&client);
                let config_text = config_text.clone();
                let input_status = status_tx.clone();
                tokio::spawn(async move {
                    let socket = match client.websocket("/ws/rdp/input").await {
                        Ok(socket) => socket,
                        Err(error) => {
                            let _ = input_status
                                .try_send(format!("Input channel unavailable: {error}"));
                            return;
                        }
                    };
                    let (mut sender, mut receiver) = socket.split();
                    if sender
                        .send(Message::Text(config_text.into()))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    // Wait for the capabilities handshake before sending input.
                    let ready = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                        while let Some(message) = receiver.next().await {
                            match message {
                                Ok(Message::Text(text)) => {
                                    if let Ok(value) = serde_json::from_str::<Value>(&text)
                                        && value["type"].as_str() == Some("capabilities")
                                    {
                                        return true;
                                    }
                                    if value_has_error(&text) {
                                        return false;
                                    }
                                }
                                Ok(Message::Ping(payload)) => {
                                    if sender.send(Message::Pong(payload)).await.is_err() {
                                        return false;
                                    }
                                }
                                Ok(Message::Close(_)) | Err(_) | Ok(_) => return false,
                            }
                        }
                        false
                    })
                    .await
                    .unwrap_or(false);
                    if !ready {
                        return;
                    }
                    let mut next_id = 1_u64;
                    loop {
                        tokio::select! {
                            input = input_rx.recv() => match input {
                                Some(data) => {
                                    let text = json!({"type":"input","id":next_id,"data":data}).to_string();
                                    next_id = next_id.wrapping_add(1).max(1);
                                    if sender.send(Message::Text(text.into())).await.is_err() { break; }
                                }
                                None => break,
                            },
                            message = receiver.next() => match message {
                                Some(Ok(Message::Text(text))) => {
                                    if let Some(error) = value_error(&text) {
                                        let _ = input_status.try_send(format!("Input error: {error}"));
                                    }
                                }
                                Some(Ok(Message::Ping(payload))) => {
                                    if sender.send(Message::Pong(payload)).await.is_err() { break; }
                                }
                                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                                _ => {}
                            }
                        }
                    }
                })
            };
            let mut format_codec = VideoCodec::Jpeg;
            let mut desktop_size = (0_u32, 0_u32);
            let mut jpeg_fallback: Option<VideoDecoder> = None;
            let mut jpeg_fallback_noted = false;
            let mut last_status = String::new();
            let mut last_processed = 0_u64;
            let mut last_jpeg_processed = 0_u64;
            let mut decoder_task = tokio::time::interval(std::time::Duration::from_millis(4));
            decoder_task.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let _ = status_tx.send("Connected; waiting for first frame…".into()).await;
            loop {
                tokio::select! {
                    message = receiver.next() => match message {
                        Some(Ok(Message::Text(text))) => {
                            let Ok(value) = serde_json::from_str::<Value>(&text) else { continue; };
                            match value["type"].as_str() {
                                Some("desktop_format") => {
                                    if let Some(format) = winmng_client_core::remote::desktop_format(&value) {
                                        format_codec = if format.codec == "h264" { VideoCodec::H264 } else { VideoCodec::Jpeg };
                                        let encoder = if format.encoder.is_empty() { "unknown".to_owned() } else { format.encoder };
                                        let message = format!("Stream: {} · encoder {}", format.codec, encoder);
                                        if message != last_status {
                                            last_status = message.clone();
                                            let _ = status_tx.send(message).await;
                                        }
                                    }
                                }
                                Some("desktop_size") => {
                                    let width = value["width"].as_u64().unwrap_or(0) as u32;
                                    let height = value["height"].as_u64().unwrap_or(0) as u32;
                                    if width > 0 && height > 0 { desktop_size = (width, height); }
                                }
                                Some("codec_fallback") => {
                                    format_codec = VideoCodec::Jpeg;
                                    let reason = value["reason"].as_str().unwrap_or("encoder unavailable");
                                    let _ = status_tx.send(format!("H.264 unavailable; using JPEG ({reason})")).await;
                                }
                                Some("capabilities") => {
                                    let _ = status_tx.send("Negotiated desktop stream".into()).await;
                                }
                                _ => {
                                    if let Some(error) = value["error"].as_str() {
                                        let _ = status_tx.send(format!("Remote error: {error}")).await;
                                        break;
                                    }
                                }
                            }
                            ctx.request_repaint();
                        }
                        Some(Ok(Message::Binary(bytes))) => {
                            let Some((rect, payload)) = winmng_client_core::remote::decode_frame(&bytes) else {
                                let _ = status_tx.send("Received an invalid desktop frame".into()).await;
                                let _ = ack_tx.try_send(1);
                                continue;
                            };
                            let (desktop_width, desktop_height) = if format_codec == VideoCodec::H264 {
                                (rect.width, rect.height)
                            } else if desktop_size.0 >= rect.x.saturating_add(rect.width)
                                && desktop_size.1 >= rect.y.saturating_add(rect.height)
                                && desktop_size.0 > 0
                            {
                                desktop_size
                            } else {
                                (rect.x + rect.width, rect.y + rect.height)
                            };
                            let packet = VideoPacket {
                                codec: format_codec,
                                metadata: FrameMetadata {
                                    x: rect.x,
                                    y: rect.y,
                                    width: rect.width,
                                    height: rect.height,
                                    desktop_width,
                                    desktop_height,
                                },
                                data: payload.to_vec(),
                            };
                            let submitted = if format_codec == VideoCodec::Jpeg
                                && preference == DecoderPreference::Gpu
                            {
                                if jpeg_fallback.is_none() {
                                    match new_decoder(DecoderPreference::Cpu, &android_vm) {
                                        Ok(fallback) => {
                                            jpeg_fallback = Some(fallback);
                                            if !jpeg_fallback_noted {
                                                jpeg_fallback_noted = true;
                                                let _ = status_tx
                                                    .send(
                                                        "JPEG fallback uses the CPU decoder (GPU mode applies to H.264)."
                                                            .into(),
                                                    )
                                                    .await;
                                            }
                                        }
                                        Err(error) => {
                                            let _ = status_tx
                                                .send(format!("Video: {error}"))
                                                .await;
                                            let _ = ack_tx.try_send(1);
                                            continue;
                                        }
                                    }
                                }
                                jpeg_fallback
                                    .as_ref()
                                    .ok_or(winmng_client_video::DecodeError::Stopped)
                                    .and_then(|fallback| fallback.submit(packet))
                            } else {
                                decoder.submit(packet)
                            };
                            if let Err(error) = submitted {
                                let _ = status_tx.send(format!("Video: {error}")).await;
                                // The server sent this frame but it will never be decoded;
                                // release its flow-control credit instead of stalling.
                                let _ = ack_tx.try_send(1);
                            }
                            ctx.request_repaint();
                        }
                        Some(Ok(Message::Ping(payload))) => {
                            if sender.send(Message::Pong(payload)).await.is_err() { break; }
                        }
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                            let _ = status_tx.send("Remote desktop disconnected".into()).await;
                            break;
                        }
                        _ => {}
                    },
                    ack = ack_rx.recv() => match ack {
                        Some(count) => {
                            let text = json!({"type":"frame_ack"}).to_string();
                            for _ in 0..count.min(1024) {
                                if sender.send(Message::Text(text.clone().into())).await.is_err() { break; }
                            }
                        }
                        None => break,
                    },
                    _ = decoder_task.tick() => {
                        if let Some(frame) = decoder.take_latest() {
                            worker_frames.publish(frame.frame);
                            ctx.request_repaint();
                        }
                        if let Some(fallback) = &jpeg_fallback
                            && let Some(frame) = fallback.take_latest()
                        {
                            worker_frames.publish(frame.frame);
                            ctx.request_repaint();
                        }
                        // Release one flow-control credit for every packet the decoder
                        // finished processing, including packets that produced no frame.
                        let status = decoder.status();
                        if status.processed_packets > last_processed {
                            let delta = status.processed_packets - last_processed;
                            last_processed = status.processed_packets;
                            let _ = ack_tx.try_send(delta);
                        }
                        let fallback_status = jpeg_fallback.as_ref().map(VideoDecoder::status);
                        if let Some(fallback_status) = &fallback_status
                            && fallback_status.processed_packets > last_jpeg_processed
                        {
                            let delta = fallback_status.processed_packets - last_jpeg_processed;
                            last_jpeg_processed = fallback_status.processed_packets;
                            let _ = ack_tx.try_send(delta);
                        }
                        let active_status = if format_codec == VideoCodec::Jpeg
                            && fallback_status.is_some()
                        {
                            fallback_status.as_ref().unwrap_or(&status)
                        } else {
                            &status
                        };
                        let name = if active_status.decoder_name.is_empty() { "initializing".to_owned() } else { active_status.decoder_name.clone() };
                        let mode = match active_status.mode {
                            winmng_client_video::DecoderMode::Pending => "pending",
                            winmng_client_video::DecoderMode::Cpu => "CPU",
                            winmng_client_video::DecoderMode::Hardware => "GPU",
                            winmng_client_video::DecoderMode::Failed => "failed",
                        };
                        let hardware = if active_status.hardware_verified { " · hardware verified" } else { "" };
                        let mut message = format!("Decoder: {name} ({mode}{hardware}) · {} frames", active_status.decoded_frames);
                        if let Some(error) = active_status.last_error.as_deref() {
                            message.push_str(&format!(" · {error}"));
                        }
                        if message != last_status {
                            last_status = message.clone();
                            let _ = status_tx.try_send(message);
                        }
                    }
                }
            }
            decoder.reset();
            if let Some(fallback) = &jpeg_fallback {
                fallback.reset();
            }
            input_task.abort();
        });
        Self {
            status,
            frames,
            input: input_tx,
            task,
        }
    }

    pub fn take_frame(&self) -> Option<RenderedFrame> {
        self.frames.take()
    }

    pub fn input(&self, value: Value) -> Result<(), String> {
        match self.input.try_send(value) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(value)) if value["action"].as_str() == Some("mousemove") => {
                Ok(())
            }
            Err(TrySendError::Full(_)) => Err("Desktop input queue is full".into()),
            Err(TrySendError::Closed(_)) => Err("Remote input connection is closed".into()),
        }
    }
}

impl Drop for RemoteStream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn value_error(text: &str) -> Option<String> {
    serde_json::from_str::<Value>(text).ok().and_then(|value| {
        value
            .get("error")
            .and_then(Value::as_str)
            .map(str::to_owned)
    })
}

fn value_has_error(text: &str) -> bool {
    value_error(text).is_some()
}
