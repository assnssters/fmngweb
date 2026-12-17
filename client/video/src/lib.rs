//! Native decoding with a two-packet input queue and one replaceable output frame.
//!
//! A session owns one [`VideoDecoder`]. Network/UI threads call [`VideoDecoder::submit`]
//! without waiting for codec work, then upload [`RenderedFrame::rgba`] from
//! [`VideoDecoder::take_latest`] to their texture renderer. No UI runtime is required.
//!
//! H.264 packets are complete Annex B access units, with SPS/PPS accompanying the
//! first IDR and every resize/reconnect. They describe the full desktop; JPEG may
//! describe a damage rectangle. Queue overflow rejects the packet and invalidates
//! H.264 references: request an IDR with SPS/PPS when `status().needs_keyframe` is set.
//! GPU preference applies strictly to H.264; JPEG has only a CPU implementation
//! and is rejected in that mode. Hardware mode is published only after a hardware
//! decoder has produced a frame. Color conversion and texture upload use the CPU.

mod h264;
mod jpeg;
mod yuv;

#[cfg(all(feature = "android-mediacodec", target_os = "android"))]
mod android;
#[cfg(all(
    feature = "desktop-ffmpeg",
    any(target_os = "linux", target_os = "windows")
))]
mod ffmpeg;

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Maximum size of any packed RGBA frame, including decoded coded dimensions.
pub const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_PACKET_BYTES: usize = 8 * 1024 * 1024;
pub const INPUT_QUEUE_CAPACITY: usize = 2;
pub const MAX_DIMENSION: u32 = 8192;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedFrame {
    pub width: u32,
    pub height: u32,
    /// Tightly packed, top-to-bottom RGBA8 with opaque alpha.
    pub rgba: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DecoderPreference {
    #[default]
    Auto,
    Cpu,
    Gpu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    Jpeg,
    H264,
}

pub type Codec = VideoCodec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameMetadata {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub desktop_width: u32,
    pub desktop_height: u32,
}

impl FrameMetadata {
    pub fn full_desktop(width: u32, height: u32) -> Self {
        Self {
            x: 0,
            y: 0,
            width,
            height,
            desktop_width: width,
            desktop_height: height,
        }
    }

    fn validate(self, codec: VideoCodec) -> Result<(), DecodeError> {
        rgba_len(self.width, self.height)?;
        rgba_len(self.desktop_width, self.desktop_height)?;
        if self
            .x
            .checked_add(self.width)
            .is_none_or(|v| v > self.desktop_width)
            || self
                .y
                .checked_add(self.height)
                .is_none_or(|v| v > self.desktop_height)
        {
            return Err(DecodeError::InvalidData("rectangle exceeds desktop".into()));
        }
        if codec == VideoCodec::H264
            && (self.x != 0
                || self.y != 0
                || self.width != self.desktop_width
                || self.height != self.desktop_height)
        {
            return Err(DecodeError::InvalidData(
                "H.264 requires a full-desktop rectangle".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct VideoPacket {
    pub codec: VideoCodec,
    pub metadata: FrameMetadata,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedFrame {
    pub metadata: FrameMetadata,
    pub frame: RenderedFrame,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DecoderBackend {
    #[default]
    Uninitialized,
    ZuneJpeg,
    OpenH264,
    AndroidMediaCodec,
    FfmpegVaapi,
    FfmpegD3d11va,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DecoderMode {
    #[default]
    Pending,
    Cpu,
    Hardware,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DecoderStatus {
    pub backend: DecoderBackend,
    pub mode: DecoderMode,
    pub decoder_name: String,
    /// Set only after verified hardware output; never inferred from preference.
    pub hardware_verified: bool,
    pub needs_keyframe: bool,
    /// The most recent failure, including a reason for Auto's CPU fallback.
    pub last_error: Option<String>,
    pub decoded_frames: u64,
    pub rejected_packets: u64,
    /// Number of submitted packets the worker has finished processing,
    /// including packets that produced no output (for example H.264 frames
    /// skipped while waiting for an IDR).
    pub processed_packets: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    InvalidData(String),
    LimitExceeded(&'static str),
    QueueFull,
    Stopped,
    Unsupported(String),
    Codec(String),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidData(s) => write!(f, "invalid video data: {s}"),
            Self::LimitExceeded(s) => write!(f, "video limit exceeded: {s}"),
            Self::QueueFull => f.write_str("decoder queue full; request a new H.264 keyframe"),
            Self::Stopped => f.write_str("video decoder stopped"),
            Self::Unsupported(s) => write!(f, "decoder unavailable: {s}"),
            Self::Codec(s) => write!(f, "video decoder: {s}"),
        }
    }
}

impl std::error::Error for DecodeError {}

#[derive(Default)]
struct Shared {
    latest: Mutex<Option<DecodedFrame>>,
    status: Mutex<DecoderStatus>,
    stop: AtomicBool,
    discontinuity: AtomicBool,
    // Allows Drop to interrupt a blocked pipe write before joining the worker.
    #[cfg(all(
        feature = "desktop-ffmpeg",
        any(target_os = "linux", target_os = "windows")
    ))]
    child: Mutex<Option<std::process::Child>>,
}

pub struct VideoDecoder {
    sender: Option<SyncSender<VideoPacket>>,
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    preference: DecoderPreference,
}

pub type Decoder = VideoDecoder;

#[derive(Default)]
struct PlatformContext {
    #[cfg(all(feature = "android-mediacodec", target_os = "android"))]
    java_vm: Option<Arc<jni::JavaVM>>,
}

impl VideoDecoder {
    /// Starts the worker; codec initialization happens on the first packet.
    /// Inspect `status()` for asynchronous initialization/decode failures.
    pub fn new(preference: DecoderPreference) -> Result<Self, DecodeError> {
        Self::start(preference, PlatformContext::default())
    }

    /// Supplies the Android application's existing JVM for hardware-codec discovery.
    /// This uses `MediaCodecInfo.isHardwareAccelerated` (Android 10/API 29+).
    /// Without a JVM, Auto uses OpenH264 and Gpu reports an initialization failure.
    #[cfg(all(feature = "android-mediacodec", target_os = "android"))]
    pub fn with_android_vm(
        preference: DecoderPreference,
        java_vm: Arc<jni::JavaVM>,
    ) -> Result<Self, DecodeError> {
        Self::start(
            preference,
            PlatformContext {
                java_vm: Some(java_vm),
            },
        )
    }

    fn start(preference: DecoderPreference, context: PlatformContext) -> Result<Self, DecodeError> {
        let shared = Arc::new(Shared::default());
        let worker_shared = Arc::clone(&shared);
        let (sender, receiver) = mpsc::sync_channel(INPUT_QUEUE_CAPACITY);
        let worker = thread::Builder::new()
            .name("winmng-video".into())
            .spawn(move || run(receiver, worker_shared, preference, context))
            .map_err(|e| DecodeError::Codec(e.to_string()))?;
        Ok(Self {
            sender: Some(sender),
            shared,
            worker: Some(worker),
            preference,
        })
    }

    /// Never waits for codec work. On overflow the caller must request a keyframe.
    /// Invalid packet data is rejected before ownership enters the bounded queue.
    pub fn submit(&self, packet: VideoPacket) -> Result<(), DecodeError> {
        packet.metadata.validate(packet.codec)?;
        if packet.data.is_empty() {
            return Err(DecodeError::InvalidData("empty packet".into()));
        }
        if packet.data.len() > MAX_PACKET_BYTES || packet.data.capacity() > MAX_PACKET_BYTES {
            return Err(DecodeError::LimitExceeded("encoded packet exceeds 8 MiB"));
        }
        if packet.codec == VideoCodec::Jpeg && self.preference == DecoderPreference::Gpu {
            return Err(DecodeError::Unsupported("JPEG decoding is CPU-only".into()));
        }
        if self.shared.stop.load(Ordering::Acquire) {
            return Err(DecodeError::Stopped);
        }
        let h264 = packet.codec == VideoCodec::H264;
        match self
            .sender
            .as_ref()
            .ok_or(DecodeError::Stopped)?
            .try_send(packet)
        {
            Ok(()) => Ok(()),
            Err(TrySendError::Disconnected(_)) => Err(DecodeError::Stopped),
            Err(TrySendError::Full(_)) => {
                let mut status = lock(&self.shared.status);
                status.rejected_packets = status.rejected_packets.saturating_add(1);
                if h264 {
                    status.needs_keyframe = true;
                    self.shared.discontinuity.store(true, Ordering::Release);
                }
                Err(DecodeError::QueueFull)
            }
        }
    }

    pub fn take_latest(&self) -> Option<DecodedFrame> {
        lock(&self.shared.latest).take()
    }

    pub fn status(&self) -> DecoderStatus {
        lock(&self.shared.status).clone()
    }

    /// Invalidates H.264 references after reconnect/packet loss. Subsequent access
    /// units must include an IDR, preferably with repeated SPS/PPS.
    pub fn reset(&self) {
        self.shared.discontinuity.store(true, Ordering::Release);
        lock(&self.shared.latest).take();
        lock(&self.shared.status).needs_keyframe = true;
    }
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.sender.take();
        #[cfg(all(
            feature = "desktop-ffmpeg",
            any(target_os = "linux", target_os = "windows")
        ))]
        ffmpeg::kill_child(&self.shared);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run(
    receiver: Receiver<VideoPacket>,
    shared: Arc<Shared>,
    preference: DecoderPreference,
    context: PlatformContext,
) {
    let mut stream = h264::Stream::new(preference, context, Arc::clone(&shared));
    while !shared.stop.load(Ordering::Acquire) {
        if shared.discontinuity.swap(false, Ordering::AcqRel) {
            stream.reset();
        }
        let packet = match receiver.recv_timeout(Duration::from_millis(4)) {
            Ok(packet) => Some(packet),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        if let Some(packet) = packet {
            let result = match packet.codec {
                VideoCodec::Jpeg => {
                    stream.reset();
                    jpeg::decode(&packet.data, packet.metadata).map(|frame| {
                        let mut status = lock(&shared.status);
                        status.backend = DecoderBackend::ZuneJpeg;
                        status.mode = DecoderMode::Cpu;
                        status.hardware_verified = false;
                        status.decoder_name = "zune-jpeg (Rust CPU)".into();
                        status.needs_keyframe = false;
                        drop(status);
                        publish(&shared, packet.metadata, frame);
                    })
                }
                VideoCodec::H264 => stream.feed(&packet),
            };
            if let Err(error) = result {
                let mut status = lock(&shared.status);
                status.last_error = Some(error.to_string());
                status.rejected_packets = status.rejected_packets.saturating_add(1);
                if packet.codec == VideoCodec::H264 {
                    status.needs_keyframe = true;
                }
            }
            let mut status = lock(&shared.status);
            status.processed_packets = status.processed_packets.saturating_add(1);
        }
        if let Err(error) = stream.poll() {
            lock(&shared.status).last_error = Some(error.to_string());
        }
    }
}

fn publish(shared: &Shared, metadata: FrameMetadata, frame: RenderedFrame) {
    // Replace before publishing to keep only one queued output frame.
    *lock(&shared.latest) = Some(DecodedFrame { metadata, frame });
    let mut status = lock(&shared.status);
    status.decoded_frames = status.decoded_frames.saturating_add(1);
}

pub(crate) fn rgba_len(width: u32, height: u32) -> Result<usize, DecodeError> {
    if width == 0 || height == 0 || width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(DecodeError::LimitExceeded("dimensions must be 1..=8192"));
    }
    let len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .filter(|n| *n <= MAX_FRAME_BYTES)
        .ok_or(DecodeError::LimitExceeded("RGBA frame exceeds 32 MiB"))?;
    Ok(len)
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_dimensions_and_rectangle_without_overflow() {
        assert_eq!(rgba_len(4096, 2048).unwrap(), MAX_FRAME_BYTES);
        for (w, h) in [(0, 1), (1, 0), (u32::MAX, 2), (8192, 8192)] {
            assert!(rgba_len(w, h).is_err());
        }
        let mut meta = FrameMetadata::full_desktop(640, 480);
        meta.x = u32::MAX;
        assert!(meta.validate(VideoCodec::Jpeg).is_err());
        meta.x = 1;
        meta.width = 639;
        assert!(meta.validate(VideoCodec::Jpeg).is_ok());
        assert!(meta.validate(VideoCodec::H264).is_err());
    }

    #[test]
    fn output_slot_keeps_only_latest() {
        let shared = Shared::default();
        for color in 0..100 {
            publish(
                &shared,
                FrameMetadata::full_desktop(1, 1),
                RenderedFrame {
                    width: 1,
                    height: 1,
                    rgba: vec![color, 0, 0, 255],
                },
            );
        }
        assert_eq!(lock(&shared.latest).take().unwrap().frame.rgba[0], 99);
        assert!(lock(&shared.latest).is_none());
        assert_eq!(lock(&shared.status).decoded_frames, 100);
    }

    #[test]
    fn gpu_does_not_silently_decode_jpeg_in_software() {
        let decoder = VideoDecoder::new(DecoderPreference::Gpu).unwrap();
        let error = decoder
            .submit(VideoPacket {
                codec: VideoCodec::Jpeg,
                metadata: FrameMetadata::full_desktop(1, 1),
                data: vec![1],
            })
            .unwrap_err();
        assert!(matches!(error, DecodeError::Unsupported(_)));
        assert!(!decoder.status().hardware_verified);
    }
}
