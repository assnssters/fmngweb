//! Authenticated desktop sessions. Video uses a 16-byte little-endian
//! (x, y, width, height) header and one JPEG rectangle or H.264 access unit.
//! Input has an independent, ordered channel so a slow video link cannot
//! block releases. Native capture and encoding live on a bounded worker.
use crate::config;
use crate::{ApiError, AppState};
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{
        Query, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
#[cfg(not(windows))]
#[path = "remote_gpu.rs"]
mod remote_gpu;
#[path = "remote_h264.rs"]
mod remote_h264;
#[path = "remote_input.rs"]
mod remote_input;
#[cfg(not(windows))]
#[path = "remote_linux.rs"]
mod remote_linux;
#[path = "remote_power.rs"]
mod remote_power;
#[path = "remote_stream.rs"]
mod remote_stream;
const MAX_CAPTURE_PIXELS: u64 = 8_388_608;
const MAX_JPEG_BYTES: usize = 24 * 1024 * 1024;
// Match the browser's total decode queue, even with an eight-frame window.
const FRAME_BYTE_BUDGET: usize = 2 * MAX_JPEG_BYTES;
// Keep the format message before each rectangle for older viewers.
const JPEG_FORMAT: &str =
    r#"{"type":"desktop_format","codec":"jpeg","encoder":"builtin","preset":"auto"}"#;
const MAX_TEXT_BYTES: usize = 4096;
const MAX_CLIPBOARD_BYTES: usize = 4 * 1024 * 1024;
// A byte such as U+0001 expands to six JSON bytes. Keep this exception
// local to clipboard requests, including the loopback Windows agent.
const MAX_CLIPBOARD_JSON: usize = MAX_CLIPBOARD_BYTES * 6 + 4096;
// The ACK deadline starts only after a successful send. Allow a temporary TCP
// backlog to drain without giving a stalled decoder more capture credits.
const FRAME_SEND_TIMEOUT: Duration = Duration::from_secs(12);
const FRAME_ACK_TIMEOUT: Duration = Duration::from_secs(5);
const FRAME_ACK_WINDOW: usize = 8;
const MAX_CAPTURES: usize = 4;
const CAPTURE_BUSY: &str = "All four desktop capture slots are in use";
static STOPPING: AtomicBool = AtomicBool::new(false);
fn blocking_send<T>(tx: &mpsc::Sender<T>, mut item: T) -> Result<(), ()> {
    loop {
        if STOPPING.load(Ordering::Acquire) {
            return Err(());
        }
        match tx.try_send(item) {
            Ok(()) => return Ok(()),
            Err(mpsc::error::TrySendError::Closed(_)) => return Err(()),
            Err(mpsc::error::TrySendError::Full(v)) => {
                item = v;
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}
async fn send_socket(
    socket: &mut (impl futures_util::Sink<Message> + Unpin),
    message: Message,
) -> Result<(), ()> {
    let timeout = if matches!(message, Message::Binary(_)) {
        FRAME_SEND_TIMEOUT
    } else {
        Duration::from_secs(5)
    };
    tokio::time::timeout(timeout, socket.send(message))
        .await
        .map_err(|_| ())?
        .map_err(|_| ())
}

// Browsers answer control frames even when the page is backgrounded. A lost
// TCP connection must not hold an input worker or a native button indefinitely.
struct InputHeartbeat {
    ticks: tokio::time::Interval,
    last_response: tokio::time::Instant,
}
impl InputHeartbeat {
    fn new() -> Self {
        let now = tokio::time::Instant::now();
        let period = Duration::from_secs(10);
        let mut ticks = tokio::time::interval_at(now + period, period);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        Self {
            ticks,
            last_response: now,
        }
    }
    fn received(&mut self) {
        self.last_response = tokio::time::Instant::now();
    }
    async fn ping(&mut self) -> Option<Message> {
        self.ticks.tick().await;
        (self.last_response.elapsed() < Duration::from_secs(30))
            .then(|| Message::Ping(Bytes::new()))
    }
}

pub struct RemoteState {
    selected: Mutex<HashMap<String, (CaptureConfig, Instant)>>,
    tokens: Mutex<HashMap<u32, String>>,
    captures: Arc<Semaphore>,
    capture_waiters: Semaphore,
    input_streams: Arc<Semaphore>,
    input_revoked: watch::Sender<()>,
    http_drags: remote_input::HttpDrags,
    desktop_operations: Arc<Semaphore>,
    audio_streams: Arc<Semaphore>,
    client: reqwest::Client,
    stream_client: reqwest::Client,
    pub desktop_config: Mutex<config::RemoteDesktopConfig>,
    #[cfg(not(windows))]
    desktop_environment: remote_linux::DesktopEnvironment,
    #[cfg(not(windows))]
    discovery: Arc<remote_linux::Discovery>,
    settings_write: Mutex<()>,
    video_capabilities: tokio::sync::OnceCell<Value>,
}
impl RemoteState {
    pub fn new(root: &Path) -> Self {
        let desktop_config = crate::config::load(root)
            .map(|c| c.remote_desktop)
            .unwrap_or_default();
        Self::with_config(desktop_config)
    }
    pub fn new_with_config(root: &Path, desktop_config: config::RemoteDesktopConfig) -> Self {
        let _ = root;
        Self::with_config(desktop_config)
    }
    fn with_config(desktop_config: config::RemoteDesktopConfig) -> Self {
        Self {
            selected: Mutex::new(HashMap::new()),
            tokens: Mutex::new(HashMap::new()),
            captures: Arc::new(Semaphore::new(MAX_CAPTURES)),
            capture_waiters: Semaphore::new(MAX_CAPTURES),
            input_streams: Arc::new(Semaphore::new(8)),
            input_revoked: watch::Sender::new(()),
            http_drags: Default::default(),
            desktop_operations: Arc::new(Semaphore::new(8)),
            audio_streams: Arc::new(Semaphore::new(2)),
            client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(3))
                .timeout(Duration::from_secs(15))
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("HTTP client"),
            stream_client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(3))
                .read_timeout(Duration::from_secs(15))
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("Streaming HTTP client"),
            desktop_config: Mutex::new(desktop_config),
            #[cfg(not(windows))]
            desktop_environment: remote_linux::DesktopEnvironment::default(),
            #[cfg(not(windows))]
            discovery: Arc::new(remote_linux::Discovery::default()),
            settings_write: Mutex::new(()),
            video_capabilities: tokio::sync::OnceCell::new(),
        }
    }
}

pub fn router() -> Router<AppState> {
    let clipboard = get(clipboard_get)
        .post(clipboard_set)
        .layer(axum::extract::DefaultBodyLimit::max(MAX_CLIPBOARD_JSON))
        .layer(axum::middleware::from_fn(clipboard_response_limits));
    Router::new()
        .route("/ws/rdp", get(rdp))
        .route("/ws/rdp/input", get(rdp_input))
        .route("/api/rdp/screenshot", get(screenshot))
        .route("/api/monitor/screenshot", get(screenshot))
        .route("/api/monitor/list", get(monitor_list))
        .route(
            "/api/monitor/action",
            post(action).layer(axum::extract::DefaultBodyLimit::max(64 * 1024)),
        )
        .route(
            "/api/rdp/power",
            post(remote_power::power).layer(axum::extract::DefaultBodyLimit::max(1024)),
        )
        .route("/api/clipboard", clipboard.clone())
        .route("/api/rdp/clipboard", clipboard)
        .route("/api/audio/stream", get(audio))
        .route("/api/monitor/audio", get(audio))
        .route(
            "/api/rdp/settings",
            get(rdp_settings).put(update_rdp_settings),
        )
        .route("/api/rdp/capabilities", get(rdp_capabilities))
}
fn err(status: StatusCode, s: impl Into<String>) -> ApiError {
    ApiError(status, s.into())
}
fn desktop_error(s: String) -> ApiError {
    err(
        if cfg!(windows) {
            StatusCode::SERVICE_UNAVAILABLE
        } else {
            StatusCode::NOT_IMPLEMENTED
        },
        s,
    )
}
fn browser_key(headers: &HeaderMap) -> String {
    use sha2::{Digest, Sha256};
    let cookie = headers
        .get("cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let id = cookie
        .split(';')
        .find_map(|p| p.trim().strip_prefix("winmng_session="))
        .unwrap_or("");
    format!("{:x}", Sha256::digest(id.as_bytes()))
}
#[derive(Clone, Debug)]
struct CaptureConfig {
    fps: u32,
    quality: u8,
    monitor: usize,
    scale: f64,
    resolution: Option<(u32, u32)>,
    session_id: Option<u32>,
    source: Option<String>,
    // Keep legacy clients on the source chosen for their stream without adding
    // a source field they do not send in subsequent input packets. The second
    // value is the server backend setting used when the source was chosen.
    resolved_source: Option<(String, String)>,
    backend: String,
    #[cfg(not(windows))]
    environment: remote_linux::DesktopEnvironment,
    allow_input: bool,
    frame_ack: bool,
    frame_window: usize,
    h264: Option<remote_h264::EncoderChoice>,
    // Client-selected codec: "jpeg" (built-in TurboJPEG) or "h264" (Annex B,
    // protocol 1). Unknown values fall back to JPEG.
    codec: String,
    // H.264 "auto"/"cpu"/"rust" use built-in Rust; explicit "libx264"/"gpu",
    // "h264_nvenc", "h264_qsv", "h264_amf", "h264_vaapi"). Ignored for JPEG.
    encoder: String,
    // Encoding preset: "auto" (server-chosen), "low-latency", "ultrafast",
    // "veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow".
    // Fast mode maps to the fastest legal preset for the selected encoder.
    preset: String,
    // Fast mode: encode/decode at maximum speed. Overrides fps to the
    // configured fast cap, lowers quality, and forces the fastest preset so
    // remote desktop stays smooth on weak links.
    fast_mode: bool,
    // Turbo prefers 60 FPS at high quality, still skipping identical frames.
    turbo_mode: bool,
    refresh: u64,
}
impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            fps: 30,
            quality: 70,
            monitor: 1,
            scale: 0.7,
            resolution: None,
            session_id: None,
            source: None,
            resolved_source: None,
            backend: "auto".into(),
            #[cfg(not(windows))]
            environment: remote_linux::DesktopEnvironment::default(),
            allow_input: false,
            frame_ack: false,
            frame_window: 1,
            h264: None,
            codec: "jpeg".into(),
            encoder: "auto".into(),
            preset: "auto".into(),
            fast_mode: false,
            turbo_mode: false,
            refresh: 0,
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
struct EncoderIdentity {
    fps: u32,
    quality: u8,
    h264: Option<remote_h264::EncoderChoice>,
    preset: Option<remote_h264::PresetIdentity>,
}
fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}
// A missing field can inherit the selected desktop. A malformed ID must never
// select the manager's own session or silently clamp to a different monitor.
fn validate_desktop_target(v: &Value) -> Result<(), ApiError> {
    if let Some(id) = v.get("session_id")
        && !id.is_null()
        && id.as_u64().is_none_or(|n| !(1..=47535).contains(&n))
    {
        return Err(err(StatusCode::BAD_REQUEST, "Invalid desktop session ID"));
    }
    if let Some(monitor) = v.get("monitor")
        && !monitor.is_null()
        && number(monitor).is_none_or(|n| !(1.0..=256.0).contains(&n) || n.fract() != 0.)
    {
        return Err(err(StatusCode::BAD_REQUEST, "Invalid monitor number"));
    }
    Ok(())
}
fn capture_scale(width: u32, height: u32, scale: f64, resolution: Option<(u32, u32)>) -> f64 {
    match resolution {
        Some((w, h)) => (w as f64 / width as f64)
            .min(h as f64 / height as f64)
            .min(1.),
        None => scale,
    }
}
impl CaptureConfig {
    fn update(&mut self, v: &Value) {
        if let Some(codec) = v.get("codec").and_then(Value::as_str) {
            // Client-selected codec. "h264" requires video_protocol 1; anything
            // else stays on built-in JPEG.
            self.codec = if codec == "h264" { "h264" } else { "jpeg" }.into();
            self.h264 = if codec == "h264" && v["video_protocol"].as_u64() == Some(1) {
                remote_h264::EncoderChoice::parse(v["encoder"].as_str().unwrap_or(&self.encoder))
            } else {
                None
            };
        }
        if let Some(encoder) = v.get("encoder").and_then(Value::as_str)
            && encoder.len() <= 32
        {
            self.encoder = encoder.to_string();
            // An encoder-only patch can change a negotiated H.264 stream,
            // but a stored preference must never opt a legacy client into it.
            if self.h264.is_some() {
                self.h264 = remote_h264::EncoderChoice::parse(encoder);
            }
        }
        if let Some(preset) = v.get("preset").and_then(Value::as_str) {
            self.preset = remote_h264::normalize_preset(preset).to_owned();
        }
        if let Some(fast) = v.get("fast_mode").and_then(Value::as_bool) {
            self.fast_mode = fast;
        }
        if let Some(turbo) = v.get("turbo_mode").and_then(Value::as_bool) {
            self.turbo_mode = turbo;
        }
        if let Some(ack) = v.get("frame_ack").and_then(Value::as_bool) {
            self.frame_ack = ack;
        }
        if let Some(window) = v.get("frame_window").and_then(Value::as_u64) {
            self.frame_window = window.clamp(1, FRAME_ACK_WINDOW as u64) as usize;
        }
        if let Some(n) = v.get("fps").and_then(number).filter(|n| n.is_finite()) {
            self.fps = n.clamp(1., config::MAX_REMOTE_FPS as f64) as u32
        }
        if let Some(n) = v.get("quality").and_then(number).filter(|n| n.is_finite()) {
            self.quality = n.clamp(10., 100.) as u8
        }
        if let Some(n) = v.get("monitor").and_then(number).filter(|n| n.is_finite()) {
            self.monitor = n.clamp(1., 256.) as usize
        }
        if let Some(n) = v.get("scale").and_then(number).filter(|n| n.is_finite()) {
            self.scale = n.clamp(0.1, 1.)
        }
        if let Some(resolution) = v.get("resolution").and_then(Value::as_str) {
            self.resolution = match resolution {
                "1920x1080" => Some((1920, 1080)),
                "1600x900" => Some((1600, 900)),
                "1366x768" => Some((1366, 768)),
                "1280x720" => Some((1280, 720)),
                "854x480" => Some((854, 480)),
                _ => None,
            };
        }
        if let Some(s) = v.get("session_id") {
            self.session_id = s
                .as_u64()
                .filter(|&s| s > 0 && s <= 47535)
                .map(|s| s as u32)
        }
        if let Some(source) = v.get("source") {
            self.resolved_source = None;
            self.source = match source {
                Value::Null => None,
                Value::String(s) if s.is_empty() => None,
                Value::String(s) if s.len() <= 256 => Some(s.clone()),
                _ => Some("invalid-source".into()),
            };
        }
    }
    fn encoding_settings(&self) -> (u32, u8, &str) {
        if self.turbo_mode {
            // Turbo prioritizes image quality at a bounded capture rate.
            (60, 90, "ultrafast")
        } else if self.fast_mode {
            (config::MAX_REMOTE_FPS, 30, "ultrafast")
        } else {
            (self.fps, self.quality, &self.preset)
        }
    }
    fn encoder_identity(&self) -> EncoderIdentity {
        let (fps, quality, preset) = self.encoding_settings();
        EncoderIdentity {
            fps,
            quality,
            h264: self.h264,
            preset: self.h264.map(|choice| choice.preset_identity(preset)),
        }
    }
    fn json(&self) -> Value {
        let resolution = self
            .resolution
            .map_or_else(|| "auto".into(), |(w, h)| format!("{w}x{h}"));
        // Only h264 with video_protocol 1 is a real codec negotiation. Anything
        // else (including unknown or legacy names) stays on built-in JPEG.
        let is_h264 = self.h264.is_some();
        let codec = if is_h264 { "h264" } else { "jpeg" };
        let encoder = if is_h264 {
            self.encoder.as_str()
        } else {
            "builtin"
        };
        let preset = if is_h264 {
            self.preset.as_str()
        } else {
            "auto"
        };
        let mut value = json!({
            "fps":self.fps, "quality":self.quality, "monitor":self.monitor, "scale":self.scale,
            "resolution":resolution, "backend":self.backend, "session_id":self.session_id,
            "source":self.source, "allow_input":self.allow_input, "frame_ack":self.frame_ack,
            "frame_window":self.frame_window, "codec":codec, "encoder":encoder, "preset":preset,
            "fast_mode":self.fast_mode, "turbo_mode":self.turbo_mode
        });
        if is_h264 {
            value["video_protocol"] = json!(1);
        }
        value
    }
}
fn capture_config(state: &RemoteState) -> CaptureConfig {
    let fallback = config::RemoteDesktopConfig::default();
    let c = state
        .desktop_config
        .lock()
        .map(|c| c.clone())
        .unwrap_or(fallback);
    CaptureConfig {
        fps: c.fps.clamp(1, config::MAX_REMOTE_FPS),
        quality: c.quality.clamp(10, 100),
        monitor: 1,
        scale: c.scale.clamp(0.1, 1.0),
        resolution: None,
        session_id: None,
        source: None,
        resolved_source: None,
        #[cfg(not(windows))]
        environment: remote_linux::DesktopEnvironment {
            backend: c.backend.clone(),
            ..state.desktop_environment.clone()
        },
        backend: c.backend,
        allow_input: c.allow_input,
        frame_ack: false,
        frame_window: if c.turbo_mode { 4 } else { 1 },
        // Preferences are not a protocol handshake. Old viewers must remain
        // on JPEG until this connection explicitly negotiates video_protocol 1.
        h264: None,
        codec: c.codec,
        encoder: c.encoder,
        preset: c.preset,
        fast_mode: c.fast_mode,
        turbo_mode: c.turbo_mode,
        refresh: 0,
    }
}
fn remember(state: &RemoteState, key: &str, cfg: &CaptureConfig) {
    let Ok(mut selected) = state.selected.lock() else {
        return;
    };
    selected.retain(|_, (_, t)| t.elapsed() < Duration::from_secs(86400));
    if selected.len() >= 1024
        && !selected.contains_key(key)
        && let Some(k) = selected
            .iter()
            .min_by_key(|(_, (_, t))| *t)
            .map(|(k, _)| k.clone())
    {
        selected.remove(&k);
    }
    selected.insert(key.to_owned(), (cfg.clone(), Instant::now()));
}
fn selection(state: &RemoteState, headers: &HeaderMap) -> CaptureConfig {
    selection_for_key(state, &browser_key(headers))
}
fn selection_for_key(state: &RemoteState, key: &str) -> CaptureConfig {
    let defaults = capture_config(state);
    let Ok(mut selected) = state.selected.lock() else {
        return defaults;
    };
    selected.retain(|_, (_, t)| t.elapsed() < Duration::from_secs(86400));
    if let Some((cfg, time)) = selected.get_mut(key) {
        *time = Instant::now();
        if cfg.source.is_none() {
            if cfg
                .resolved_source
                .as_ref()
                .is_some_and(|(_, backend)| backend != &defaults.backend)
            {
                cfg.resolved_source = None;
                #[cfg(not(windows))]
                {
                    cfg.environment = defaults.environment;
                }
            }
            cfg.backend = defaults.backend;
            #[cfg(not(windows))]
            {
                cfg.environment.backend = cfg.backend.clone();
            }
        }
        cfg.allow_input = defaults.allow_input;
        return cfg.clone();
    }
    if selected.len() >= 1024
        && let Some(oldest) = selected
            .iter()
            .min_by_key(|(_, (_, time))| *time)
            .map(|(key, _)| key.clone())
    {
        selected.remove(&oldest);
    }
    #[cfg(not(windows))]
    let defaults = {
        let mut defaults = defaults;
        defaults.environment.selected_backend = Arc::new(Mutex::new(None));
        defaults
    };
    selected.insert(key.to_owned(), (defaults.clone(), Instant::now()));
    defaults
}
fn request_selection(
    state: &RemoteState,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Result<CaptureConfig, ApiError> {
    let mut cfg = selection(state, headers);
    let mut fields = serde_json::Map::new();
    for name in ["monitor", "session_id"] {
        if let Some(value) = query.get(name) {
            let field = if value.is_empty() || value == "null" {
                Value::Null
            } else {
                let max = if name == "session_id" { 47535 } else { 256 };
                let number = value
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=max).contains(n))
                    .ok_or_else(|| err(StatusCode::BAD_REQUEST, "Invalid desktop target"))?;
                Value::from(number)
            };
            fields.insert(name.into(), field);
        }
    }
    for name in ["source", "scale", "quality", "resolution"] {
        if let Some(value) = query.get(name) {
            fields.insert(
                name.into(),
                if value.is_empty() || value == "null" {
                    Value::Null
                } else {
                    Value::String(value.clone())
                },
            );
        }
    }
    cfg.update(&Value::Object(fields));
    Ok(cfg)
}

async fn resolve_selection(state: &RemoteState, cfg: &mut CaptureConfig) -> Result<(), ApiError> {
    if cfg
        .session_id
        .is_some_and(|sid| sid != crate::windows_agent::own_session_id())
    {
        return if cfg.source.is_some() {
            Err(err(
                StatusCode::BAD_REQUEST,
                "A local display source cannot select a Windows session",
            ))
        } else {
            Ok(())
        };
    }
    #[cfg(windows)]
    {
        let _ = state;
        if cfg.source.is_some() {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "Unknown desktop source; refresh displays",
            ));
        }
    }
    #[cfg(not(windows))]
    {
        if cfg
            .source
            .as_ref()
            .is_some_and(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "Invalid desktop source; refresh displays",
            ));
        }
        if cfg.source.is_none() && cfg.resolved_source.is_none() {
            let defaults = capture_config(state);
            cfg.backend = defaults.backend;
            cfg.environment = defaults.environment;
        }
        let sources = state
            .discovery
            .sources(&state.desktop_environment, false)
            .await
            .map_err(desktop_error)?;
        let backend = remote_linux::requested_backend(&cfg.backend);
        let selected = if let Some(id) = cfg
            .source
            .as_ref()
            .or_else(|| cfg.resolved_source.as_ref().map(|(id, _)| id))
        {
            Some(sources.iter().find(|s| &s.id == id).ok_or_else(|| {
                err(
                    StatusCode::CONFLICT,
                    "Desktop source is unavailable; refresh displays",
                )
            })?)
        } else {
            sources
                .iter()
                .find(|s| backend == "auto" || backend == s.environment.backend)
        };
        if let Some(source) = selected {
            // Older clients omit source in their input packets. Keep that
            // protocol while pinning capture/input to the same environment.
            cfg.environment = source.environment.clone();
            if cfg.source.is_none() && cfg.resolved_source.is_none() {
                cfg.resolved_source = Some((source.id.clone(), cfg.backend.clone()));
            }
            cfg.backend = source.environment.backend.clone();
        }
    }
    Ok(())
}

fn input_ack(id: u64, result: Result<(), ApiError>) -> Value {
    match result {
        Ok(()) => json!({"type":"input_ack","id":id,"ok":true}),
        Err(ApiError(status, error)) => {
            json!({"type":"input_ack","id":id,"ok":false,"status":status.as_u16(),"error":error})
        }
    }
}

fn update_held_buttons(
    held: &mut HashMap<String, (CaptureConfig, Value)>,
    action: &str,
    button: &str,
    succeeded: bool,
    press: Option<(CaptureConfig, Value)>,
) {
    if !succeeded {
        return;
    }
    match action {
        "mousedown" => {
            if let Some(press) = press {
                held.insert(button.to_owned(), press);
            }
        }
        "mouseup" => {
            held.remove(button);
        }
        _ => {}
    }
}

fn socket_input(value: &Value, cfg: &CaptureConfig) -> Result<(u64, Value), ApiError> {
    let id = value["id"]
        .as_u64()
        .filter(|id| (1..=9_007_199_254_740_991).contains(id))
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "Input request id is invalid"))?;
    let data = value["data"].clone();
    validate_action(&data)?;
    let mut target = cfg.clone();
    target.update(&data);
    if target.monitor != cfg.monitor
        || target.session_id != cfg.session_id
        || target.source != cfg.source
    {
        return Err(err(
            StatusCode::CONFLICT,
            "Input destination differs from this desktop connection",
        ));
    }
    Ok((id, data))
}

struct SocketInput {
    id: u64,
    data: Value,
    cfg: CaptureConfig,
}
async fn agent(state: &RemoteState, sid: u32) -> Result<(u16, String), ApiError> {
    agent_with_launcher(state, sid, crate::windows_agent::ensure_agent).await
}
async fn agent_with_launcher<F>(
    state: &RemoteState,
    sid: u32,
    launch: F,
) -> Result<(u16, String), ApiError>
where
    F: FnOnce(u32, &str, u16) -> Result<u16, String> + Send + 'static,
{
    let token = {
        let mut tokens = state
            .tokens
            .lock()
            .map_err(|_| desktop_error("Agent lock poisoned".into()))?;
        if tokens.len() >= 256 && !tokens.contains_key(&sid) {
            return Err(err(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many session-agent registrations",
            ));
        }
        tokens.entry(sid).or_insert_with(crate::random_id).clone()
    };
    // Reserve a free loopback port for this owned child. A fixed 18000+sid
    // port could be held by an orphan from an older manager, which made every
    // later connection to that session fail even though the desktop was alive.
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))
        .map_err(|e| desktop_error(format!("Allocate session agent port: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| desktop_error(format!("Read session agent port: {e}")))?
        .port();
    drop(listener);
    let t = token.clone();
    // A prewarmed/reused agent still listens on its original port. The launcher
    // returns that endpoint rather than rebinding or restarting a live stream.
    let port = tokio::task::spawn_blocking(move || launch(sid, &t, port))
        .await
        .map_err(|e| desktop_error(e.to_string()))?
        .map_err(desktop_error)?;
    for _ in 0..30 {
        if state
            .client
            .get(format!("http://127.0.0.1:{port}/health"))
            .header("X-Winmng-Agent-Token", &token)
            .timeout(Duration::from_millis(300))
            .send()
            .await
            .is_ok_and(|response| response.status() == StatusCode::NO_CONTENT)
        {
            return Ok((port, token));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(desktop_error(
        "Session agent did not become ready with the expected authentication token".into(),
    ))
}
async fn proxy_request(
    state: &RemoteState,
    sid: u32,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> Result<reqwest::Response, ApiError> {
    let (port, token) = agent(state, sid).await?;
    let mut request = state
        .client
        .request(method, format!("http://127.0.0.1:{port}{path}"))
        .header("X-Winmng-Agent-Token", token);
    if let Some(body) = body {
        request = request
            .header("Content-Type", "application/json")
            .body(body.to_string());
    }
    request
        .send()
        .await
        .map_err(|e| desktop_error(e.to_string()))
}
async fn proxy_json(
    state: &RemoteState,
    sid: u32,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> Result<Response, ApiError> {
    let resp = proxy_request(state, sid, method, path, body).await?;
    let status = resp.status();
    let limit = if path == "/clipboard" {
        MAX_CLIPBOARD_JSON
    } else {
        8 * 1024 * 1024
    };
    let bytes = bounded_body(resp, limit).await?;
    Ok((status, [("Content-Type", "application/json")], bytes).into_response())
}
async fn monitor_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let remote = state.remote;
    let _ = headers;
    let backend = query
        .get("backend")
        .cloned()
        .unwrap_or_else(|| capture_config(&remote).backend);
    #[cfg(not(windows))]
    {
        let sources = remote
            .discovery
            .sources(
                &remote.desktop_environment,
                query
                    .get("refresh")
                    .is_some_and(|s| s == "1" || s == "true"),
            )
            .await
            .map_err(desktop_error)?;
        let backend = remote_linux::requested_backend(&backend);
        let mut items = Vec::new();
        for source in sources {
            if backend != "auto" && backend != source.environment.backend {
                continue;
            }
            for (index, monitor) in source.monitors.iter().enumerate() {
                items.push(json!({
                    "session_id":null,"monitor":index+1,"source":source.id,
                    "backend":source.environment.backend,"display":source.display,
                    "label":format!("[{} {}] Display {} ({}x{})", source.environment.backend.to_uppercase(), source.display, index+1, monitor.width, monitor.height),
                    "width":monitor.width,"height":monitor.height,
                    "left":monitor.left,"top":monitor.top,"type":"local"
                }));
            }
        }
        Ok(Json(json!(items)))
    }
    #[cfg(windows)]
    {
        let items = tokio::task::spawn_blocking(move || {
        let mut items = crate::windows_agent::sessions();
        let monitors = {
            let _ = backend;
            platform::monitors()
        };
        let error = match monitors {
            Ok(monitors) => {
                for (index, monitor) in monitors.into_iter().enumerate() {
                    items.push(json!({
                        "session_id":null,"monitor":index+1,
                        "label":format!("[Local] Display {} ({}x{})",index+1,monitor.width,monitor.height),
                        "width":monitor.width,"height":monitor.height,
                        "left":monitor.left,"top":monitor.top,"type":"local"
                    }));
                }
                None
            }
            Err(error) => Some(error),
        };
        if items.is_empty() && let Some(error) = error {
            return Err(error);
        }
        Ok::<_, String>(items)
    })
    .await
    .map_err(|e| desktop_error(e.to_string()))?
    .map_err(desktop_error)?;
        Ok(Json(json!(items)))
    }
}
async fn rdp(
    State(state): State<AppState>,
    axum::Extension(lease): axum::Extension<crate::auth::SessionLease>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let key = browser_key(&headers);
    ws.max_message_size(64 * 1024).on_upgrade(move |socket| {
        lease.run_until_revoked(rdp_socket(socket, state.remote, key, false))
    })
}
async fn rdp_input(
    State(state): State<AppState>,
    axum::Extension(lease): axum::Extension<crate::auth::SessionLease>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let key = browser_key(&headers);
    ws.max_message_size(64 * 1024).on_upgrade(move |socket| {
        lease.run_until_revoked(rdp_input_socket(socket, state.remote, key, false))
    })
}

// Both sockets must agree on the requested destination before accepting any
// work. Only legacy video viewers can omit the entire settings message.
async fn desktop_handshake(
    socket: &mut WebSocket,
    cfg: &mut CaptureConfig,
    local_only: bool,
    input_only: bool,
) -> bool {
    let read = async {
        loop {
            match socket.recv().await {
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(Ok(Message::Text(text))) => return Some(text),
                _ => return None,
            }
        }
    };
    let text = match tokio::time::timeout(Duration::from_secs(3), read).await {
        Err(_) => return !input_only && !local_only,
        Ok(None) => return false,
        Ok(Some(text)) => text,
    };
    let parsed = serde_json::from_str::<Value>(&text)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "Invalid desktop settings"))
        .and_then(|v| {
            validate_desktop_target(&v)?;
            Ok(v)
        });
    match parsed {
        Ok(value) => {
            cfg.update(&value);
            if !input_only && value.get("frame_window").is_none() {
                cfg.frame_window = if cfg.turbo_mode { 4 } else { 1 };
            }
            // Only a private agent accepts the manager's permission flag.
            if local_only {
                cfg.allow_input = value["allow_input"].as_bool().unwrap_or(false);
            }
            true
        }
        Err(error) => {
            let message = json!({"error":error.1,"code":"capture_error"});
            let _ = send_socket(socket, Message::Text(message.to_string().into())).await;
            false
        }
    }
}

/// Control traffic has its own connection so a large, slowly transferred JPEG
/// cannot delay input reception or its small acknowledgements.
async fn rdp_input_socket(
    mut socket: WebSocket,
    state: Arc<RemoteState>,
    key: String,
    local_only: bool,
) {
    let Ok(permit) = state.input_streams.clone().try_acquire_owned() else {
        let _ = send_socket(
            &mut socket,
            Message::Text(
                json!({"error":"Maximum eight desktop input connections at once"})
                    .to_string()
                    .into(),
            ),
        )
        .await;
        return;
    };
    let mut cfg = selection_for_key(&state, &key);
    if !desktop_handshake(&mut socket, &mut cfg, local_only, true).await {
        return;
    }
    if let Err(error) = resolve_selection(&state, &mut cfg).await {
        let _ = send_socket(
            &mut socket,
            Message::Text(
                json!({"error":error.1,"code":"capture_error"})
                    .to_string()
                    .into(),
            ),
        )
        .await;
        return;
    }
    if !local_only
        && let Some(sid) = cfg
            .session_id
            .filter(|s| *s != crate::windows_agent::own_session_id())
    {
        proxy_socket(socket, state, key, sid, cfg, true).await;
        return;
    }
    let (input_tx, mut ack_rx) = socket_input_worker(state.clone(), local_only, Some(permit));
    if !local_only {
        cfg.allow_input = capture_config(&state).allow_input;
    }
    if send_socket(
        &mut socket,
        Message::Text(
            json!({"type":"capabilities","input_ws":true,"input_ack":true,"allow_input":cfg.allow_input})
                .to_string()
                .into(),
        ),
    )
    .await
    .is_err()
    {
        return;
    }
    let mut heartbeat = InputHeartbeat::new();
    loop {
        tokio::select! {
            ping = heartbeat.ping() => {
                let Some(ping) = ping else {break};
                if send_socket(&mut socket, ping).await.is_err() { break; }
            },
            ack = ack_rx.recv() => match ack {
                Some(ack) => if send_socket(&mut socket, Message::Text(ack.to_string().into())).await.is_err() { break; },
                None => break,
            },
            incoming = socket.recv() => {
                heartbeat.received();
                match incoming {
                Some(Ok(Message::Text(text))) => if let Ok(value) = serde_json::from_str::<Value>(&text)
                    && value["type"].as_str() == Some("input") {
                    let result = socket_input(&value, &cfg).and_then(|(id,data)| {
                        input_tx.try_send(SocketInput { id, data, cfg: cfg.clone() })
                            .map_err(|_|err(StatusCode::TOO_MANY_REQUESTS,"Desktop input queue is full"))
                    });
                    if let Err(error) = result
                        && send_socket(&mut socket, Message::Text(input_ack(value["id"].as_u64().unwrap_or(0), Err(error)).to_string().into())).await.is_err() { break; }
                },
                Some(Ok(Message::Ping(payload))) => if send_socket(&mut socket, Message::Pong(payload)).await.is_err() { break; },
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                _ => {},
                }
            }
        }
    }
    drop(ack_rx);
    drop(input_tx);
}

type InputChannels = (mpsc::Sender<SocketInput>, mpsc::Receiver<Value>);
fn socket_input_worker(
    state: Arc<RemoteState>,
    local_only: bool,
    permit: Option<OwnedSemaphorePermit>,
) -> InputChannels {
    let (input_tx, mut input_rx) = mpsc::channel::<SocketInput>(32);
    let (ack_tx, ack_rx) = mpsc::channel::<Value>(32);
    let mut revoked = state.input_revoked.subscribe();
    tokio::spawn(async move {
        let _permit = permit;
        let mut held = HashMap::<String, (CaptureConfig, Value)>::new();
        loop {
            // Session revocation drops the socket's acknowledgement receiver.
            // Discard queued input, but finish an in-flight native call before
            // releasing its accepted mouse presses below.
            let input = tokio::select! {
                biased;
                _ = ack_tx.closed() => break,
                _ = revoked.changed(), if !local_only => {
                    // Drop even if another viewer has re-enabled input before
                    // this worker wakes. Never replay the previous drag.
                    for _ in 0..input_rx.len() { let _ = input_rx.try_recv(); }
                    if ack_tx.try_send(json!({"type":"input_disabled"})).is_err() { break; }
                    for (_, (cfg, press)) in held.drain() {
                        remote_input::release(&state, cfg, &press).await;
                    }
                    continue;
                }
                input = input_rx.recv() => match input { Some(input) => input, None => break },
            };
            let action = input.data["action"].as_str().unwrap_or("").to_owned();
            let button = input.data["button"].as_str().unwrap_or("left").to_owned();
            let cfg = input.cfg;
            #[cfg(not(windows))]
            let cfg = {
                let mut cfg = cfg;
                cfg.environment.freeze_backend();
                cfg
            };
            let held_press = (action == "mousedown").then(|| (cfg.clone(), input.data.clone()));
            let result = execute_desktop_input(state.clone(), cfg, input.data, local_only).await;
            update_held_buttons(&mut held, &action, &button, result.is_ok(), held_press);
            // Never let a non-reading peer block cleanup on a full ACK queue.
            if ack_tx.try_send(input_ack(input.id, result)).is_err() {
                break;
            }
        }
        for (_, (cfg, press)) in held {
            remote_input::release(&state, cfg, &press).await;
        }
    });
    (input_tx, ack_rx)
}

async fn stream_permit(state: &RemoteState) -> Option<OwnedSemaphorePermit> {
    if let Ok(permit) = state.captures.clone().try_acquire_owned() {
        return Some(permit);
    }
    // A reconnect can beat the previous capture worker's cleanup.
    // Bound both the wait and the number of waiting sockets.
    let _waiter = state.capture_waiters.try_acquire().ok()?;
    tokio::time::timeout(
        Duration::from_millis(500),
        state.captures.clone().acquire_owned(),
    )
    .await
    .ok()?
    .ok()
}

struct QueuedFrame {
    frame: DesktopFrame,
    bytes: OwnedSemaphorePermit,
}
impl QueuedFrame {
    fn new(frame: DesktopFrame, mut bytes: OwnedSemaphorePermit) -> Option<Self> {
        let unused = bytes.num_permits().checked_sub(frame.packet.len())?;
        drop(bytes.split(unused));
        Some(Self { frame, bytes })
    }
}
type CaptureResult = Result<QueuedFrame, (&'static str, String)>;
struct SentFrame {
    deadline: Instant,
    _credit: OwnedSemaphorePermit,
    _bytes: OwnedSemaphorePermit,
}

// Keep metadata and its binary frame together. The caller also polls the read
// half while this future is waiting for a write, without cancelling that write.
async fn write_video_message(
    sink: &mut (impl futures_util::Sink<Message> + Unpin),
    frames: &mut mpsc::Receiver<CaptureResult>,
    acks: &mut mpsc::Receiver<Value>,
    replies: &mut mpsc::Receiver<Message>,
    unacknowledged: &AtomicBool,
) -> Result<Option<SentFrame>, ()> {
    let queued = tokio::select! {
        result = frames.recv() => match result.ok_or(())? {
            Ok(frame) => frame,
            Err((code, error)) => {
                let message = json!({"error":error,"code":code});
                send_socket(sink, Message::Text(message.to_string().into())).await?;
                return Err(());
            }
        },
        ack = acks.recv() => {
            send_socket(sink, Message::Text(ack.ok_or(())?.to_string().into())).await?;
            return Ok(None);
        }
        reply = replies.recv() => {
            send_socket(sink, reply.ok_or(())?).await?;
            return Ok(None);
        }
    };
    let QueuedFrame { frame, bytes } = queued;
    if let Some((width, height)) = frame.size {
        let size = json!({"type":"desktop_size","width":width,"height":height});
        send_socket(sink, Message::Text(size.to_string().into())).await?;
    }
    if let Some(reason) = frame.fallback {
        let fallback = json!({"type":"codec_fallback","requested_codec":"h264","codec":"jpeg","reason":reason});
        send_socket(sink, Message::Text(fallback.to_string().into())).await?;
    }
    let format = frame
        .format
        .map_or_else(|| JPEG_FORMAT.to_owned(), |format| format.to_string());
    send_socket(sink, Message::Text(format.into())).await?;
    // Some sinks deliver the packet before their flush future becomes ready.
    // Accept exactly one ACK from that point, keeping both permits until the
    // flush succeeds. An ACK during the metadata writes cannot count here.
    tokio::time::timeout(FRAME_SEND_TIMEOUT, async {
        sink.feed(Message::Binary(frame.packet.into())).await?;
        unacknowledged.store(true, Ordering::Relaxed);
        sink.flush().await
    })
    .await
    .map_err(|_| ())?
    .map_err(|_| ())?;
    Ok(Some(SentFrame {
        deadline: Instant::now() + FRAME_ACK_TIMEOUT,
        _credit: frame.credit,
        _bytes: bytes,
    }))
}

async fn rdp_socket(mut socket: WebSocket, state: Arc<RemoteState>, key: String, local_only: bool) {
    let mut cfg = selection_for_key(&state, &key);
    // Flow control belongs to this socket. A second tab may be an older client.
    cfg.frame_ack = false;
    cfg.frame_window = if cfg.turbo_mode { 4 } else { 1 };
    cfg.resolution = None;
    cfg.h264 = None;
    if !desktop_handshake(&mut socket, &mut cfg, local_only, false).await {
        return;
    }
    let Some(permit) = stream_permit(&state).await else {
        let _ = send_socket(
            &mut socket,
            Message::Text(
                json!({"error":CAPTURE_BUSY,"code":"capture_busy"})
                    .to_string()
                    .into(),
            ),
        )
        .await;
        return;
    };
    if let Err(error) = resolve_selection(&state, &mut cfg).await {
        let _ = send_socket(
            &mut socket,
            Message::Text(
                json!({"error":error.1,"code":"capture_error"})
                    .to_string()
                    .into(),
            ),
        )
        .await;
        return;
    }
    remember(&state, &key, &cfg);
    if !local_only
        && let Some(sid) = cfg
            .session_id
            .filter(|s| *s != crate::windows_agent::own_session_id())
    {
        proxy_socket(socket, state, key, sid, cfg, false).await;
        return;
    }
    let frame_ack = cfg.frame_ack;
    let window = if frame_ack { cfg.frame_window } else { 1 };
    let input = socket_input_worker(state.clone(), local_only, None);
    if !local_only {
        cfg.allow_input = capture_config(&state).allow_input;
    }
    if send_socket(
        &mut socket,
        Message::Text(
            json!({"type":"capabilities","input_ws":true,"input_ack":true,"allow_input":cfg.allow_input,"input_ws_path":"/ws/rdp/input","frame_ack":frame_ack,"frame_window":window,"video_protocol":1,"max_frame_bytes":MAX_JPEG_BYTES,"desktop_ping":true,"refresh":true})
                .to_string()
                .into(),
        ),
    )
    .await
    .is_err()
    {
        return;
    }
    let (config_tx, config_rx) = watch::channel(cfg);
    let (frames_tx, frames_rx) = mpsc::channel(window);
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        capture_loop(config_rx, frames_tx, window);
    });
    serve_video(socket.split(), state, key, input, config_tx, frames_rx).await;
}

async fn serve_video<E>(
    (mut sink, mut source): (
        impl futures_util::Sink<Message> + Unpin,
        impl futures_util::Stream<Item = Result<Message, E>> + Unpin,
    ),
    state: Arc<RemoteState>,
    key: String,
    (input_tx, mut ack_rx): InputChannels,
    config_tx: watch::Sender<CaptureConfig>,
    mut frames_rx: mpsc::Receiver<CaptureResult>,
) {
    // One sequential worker keeps keys and button transitions in order while
    // the socket remains free to receive acknowledgements and configuration.
    let (replies, mut reply_rx) = mpsc::channel(16);
    let frame_ack = config_tx.borrow().frame_ack;
    let mut awaiting = VecDeque::<SentFrame>::with_capacity(frames_rx.max_capacity());
    'stream: loop {
        let unacknowledged = AtomicBool::new(false);
        let write = write_video_message(
            &mut sink,
            &mut frames_rx,
            &mut ack_rx,
            &mut reply_rx,
            &unacknowledged,
        );
        tokio::pin!(write);
        loop {
            let deadline = awaiting.front().map_or_else(Instant::now, |f| f.deadline);
            let input = tokio::select! {
                biased;
                _ = tokio::time::sleep_until(deadline.into()), if !awaiting.is_empty() => break 'stream,
                sent = &mut write => {
                    match sent {
                        Ok(Some(frame)) if frame_ack && unacknowledged.load(Ordering::Relaxed) => awaiting.push_back(frame),
                        Ok(_) => (),
                        Err(()) => break 'stream,
                    }
                    continue 'stream;
                }
                input = source.next() => input,
            };
            let reply = match input {
                Some(Ok(Message::Text(text))) => {
                    let Ok(v) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    match v["type"].as_str() {
                        Some("frame_ack") => {
                            if awaiting.pop_front().is_none() {
                                unacknowledged.store(false, Ordering::Relaxed);
                            }
                            continue;
                        }
                        Some("desktop_ping") => {
                            let Some(id) = v["id"].as_u64() else { continue };
                            Message::Text(json!({"type":"desktop_pong","id":id}).to_string().into())
                        }
                        Some("refresh") => {
                            config_tx.send_modify(|cfg| cfg.refresh = cfg.refresh.wrapping_add(1));
                            continue;
                        }
                        Some("input") => {
                            let cfg = config_tx.borrow().clone();
                            let result = socket_input(&v, &cfg).and_then(|(id, data)| {
                                input_tx
                                    .try_send(SocketInput { id, data, cfg })
                                    .map_err(|_| {
                                        err(
                                            StatusCode::TOO_MANY_REQUESTS,
                                            "Desktop input queue is full",
                                        )
                                    })
                            });
                            let Err(error) = result else { continue };
                            let ack = input_ack(v["id"].as_u64().unwrap_or(0), Err(error));
                            Message::Text(ack.to_string().into())
                        }
                        _ => {
                            if validate_desktop_target(&v).is_err() {
                                break 'stream;
                            }
                            let mut cfg = config_tx.borrow().clone();
                            cfg.update(&v);
                            if cfg.session_id != config_tx.borrow().session_id
                                || cfg.source != config_tx.borrow().source
                            {
                                break 'stream;
                            }
                            remember(&state, &key, &cfg);
                            config_tx.send_replace(cfg);
                            continue;
                        }
                    }
                }
                Some(Ok(Message::Ping(p))) => Message::Pong(p),
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break 'stream,
                _ => continue,
            };
            if replies.try_send(reply).is_err() {
                break 'stream;
            }
        }
    }
    // Closing acknowledgements stops the worker after its current native call;
    // queued input is discarded and accepted button presses are released.
    drop(ack_rx);
    drop(input_tx);
}

fn proxy_websocket_config(
    input_only: bool,
) -> tokio_tungstenite::tungstenite::protocol::WebSocketConfig {
    let max_message_size = if input_only {
        64 * 1024
    } else {
        MAX_JPEG_BYTES
    };
    let write_buffer_size = 128 * 1024;
    tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(max_message_size))
        .max_frame_size(Some(max_message_size))
        .write_buffer_size(write_buffer_size)
        // Tungstenite requires > write_buffer_size. Leave room for one full
        // message plus its maximum (masked) frame header during backpressure.
        .max_write_buffer_size(write_buffer_size + max_message_size + 14)
}

async fn proxy_socket(
    mut socket: WebSocket,
    state: Arc<RemoteState>,
    key: String,
    sid: u32,
    mut cfg: CaptureConfig,
    input_only: bool,
) {
    let (port, token) = match agent(&state, sid).await {
        Ok(x) => x,
        Err(e) => {
            let _ = send_socket(
                &mut socket,
                Message::Text(json!({"error":e.1}).to_string().into()),
            )
            .await;
            return;
        }
    };
    let path = if input_only {
        "/ws/rdp/input"
    } else {
        "/ws/rdp"
    };
    let url = format!("ws://127.0.0.1:{port}{path}?token={token}");
    let ws_config = proxy_websocket_config(input_only);
    let (mut upstream, _) = match tokio::time::timeout(
        Duration::from_secs(5),
        tokio_tungstenite::connect_async_with_config(url, Some(ws_config), true),
    )
    .await
    {
        Ok(Ok(x)) => x,
        result => {
            let error = match result {
                Ok(Err(e)) => e.to_string(),
                _ => "Session WebSocket connection timed out".into(),
            };
            let _ = send_socket(
                &mut socket,
                Message::Text(json!({"error":error}).to_string().into()),
            )
            .await;
            return;
        }
    };
    use tokio_tungstenite::tungstenite::Message as T;
    let mut revoked = state.input_revoked.subscribe();
    cfg.allow_input = capture_config(&state).allow_input;
    if !matches!(
        tokio::time::timeout(
            Duration::from_secs(5),
            upstream.send(T::Text(cfg.json().to_string().into()))
        )
        .await,
        Ok(Ok(()))
    ) {
        return;
    }
    // Keep forwarding ACKs to the session agent when the next frame is
    // blocked on the browser's TCP socket. Neither direction spawns a task.
    let (mut sink, mut source) = socket.split();
    let (mut agent_tx, mut agent_rx) = upstream.split();
    let (replies, mut reply_rx) = mpsc::channel(16);
    let to_agent = async {
        let mut current = cfg;
        let mut heartbeat = InputHeartbeat::new();
        loop {
            let incoming = tokio::select! {
                ping = heartbeat.ping(), if input_only => {
                    let Some(ping) = ping else { break };
                    if replies.try_send(ping).is_err() {break;}
                    continue;
                }
                incoming = source.next() => incoming,
            };
            heartbeat.received();
            let text = match incoming {
                Some(Ok(Message::Text(text))) => text,
                Some(Ok(Message::Ping(p))) => {
                    if replies.try_send(Message::Pong(p)).is_err() {
                        break;
                    }
                    continue;
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                _ => continue,
            };
            let Ok(v) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            let kind = v["type"].as_str();
            if input_only && kind != Some("input") {
                continue;
            }
            if kind == Some("input") {
                let result = socket_input(&v, &current).and_then(|_| {
                    if capture_config(&state).allow_input {
                        Ok(())
                    } else {
                        Err(err(
                            StatusCode::FORBIDDEN,
                            "Remote input is disabled in remote_desktop.allow_input",
                        ))
                    }
                });
                if let Err(error) = result {
                    let ack = input_ack(v["id"].as_u64().unwrap_or(0), Err(error));
                    if replies
                        .try_send(Message::Text(ack.to_string().into()))
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }
            } else if !matches!(kind, Some("frame_ack" | "desktop_ping" | "refresh")) {
                if validate_desktop_target(&v).is_err() {
                    break;
                }
                current.update(&v);
                if current.session_id != Some(sid) {
                    break;
                }
                remember(&state, &key, &current);
            }
            let send = agent_tx.send(T::Text(text.as_str().into()));
            if !matches!(
                tokio::time::timeout(Duration::from_secs(5), send).await,
                Ok(Ok(()))
            ) {
                break;
            }
        }
    };
    let to_browser = async {
        loop {
            let message = tokio::select! {
                // Tungstenite flushes the automatic pong on the next read.
                incoming = agent_rx.next() => match incoming {
                    Some(Ok(T::Binary(data))) => Message::Binary(data),
                    Some(Ok(T::Text(text))) => Message::Text(text.as_str().into()),
                    Some(Ok(T::Close(_))) | Some(Err(_)) | None => break,
                    _ => continue,
                },
                reply = reply_rx.recv() => match reply { Some(reply) => reply, None => break },
            };
            if send_socket(&mut sink, message).await.is_err() {
                break;
            }
        }
    };
    // The private agent took its permission from the initial handshake. Drop
    // both directions on revocation so its worker releases any held buttons.
    tokio::select! { _ = revoked.changed() => (), _ = to_agent => (), _ = to_browser => () }
    let _ = tokio::time::timeout(Duration::from_secs(2), agent_tx.close()).await;
}
fn capture_loop(
    mut config: watch::Receiver<CaptureConfig>,
    tx: mpsc::Sender<CaptureResult>,
    window: usize,
) {
    let credits = Arc::new(Semaphore::new(window));
    let budget = Arc::new(Semaphore::new(FRAME_BYTE_BUDGET));
    let runtime = tokio::runtime::Handle::current();
    let mut encoder = match remote_stream::StreamEncoder::new() {
        Ok(encoder) => encoder,
        Err(error) => {
            let _ = blocking_send(&tx, Err(("encoder_error", error)));
            return;
        }
    };
    let mut capturer = None;
    let mut cfg = config.borrow_and_update().clone();
    let mut next = Instant::now();
    while !STOPPING.load(Ordering::Acquire) && !tx.is_closed() {
        // One deadline and one credit per capture. A stalled consumer never
        // leaves a stale screenshot waiting for network capacity. Settings and
        // disconnects can wake even a 1 FPS worker immediately.
        let credit = runtime.block_on(async {
            tokio::select! {
                biased;
                _ = tx.closed() => None,
                _ = config.changed() => None,
                credit = async {
                    if next > Instant::now() { tokio::time::sleep_until(next.into()).await; }
                    // Reserve space for the largest possible encoded frame
                    // before capture. Return unused bytes immediately after it.
                    let credit = credits.clone().acquire_owned().await.ok()?;
                    let bytes = budget.clone().acquire_many_owned(MAX_JPEG_BYTES as u32).await.ok()?;
                    Some((credit, bytes))
                } => credit,
            }
        });
        let Some((credit, bytes)) = credit else {
            if config.has_changed().is_err() || tx.is_closed() {
                break;
            }
            let updated = config.borrow_and_update().clone();
            let resize = (cfg.monitor, cfg.scale, cfg.resolution)
                != (updated.monitor, updated.scale, updated.resolution);
            if resize {
                capturer = None;
            }
            if resize
                || cfg.refresh != updated.refresh
                || cfg.encoder_identity() != updated.encoder_identity()
            {
                encoder.reset(cfg.h264 != updated.h264 || cfg.encoder != updated.encoder);
                next = Instant::now();
            }
            cfg = updated;
            continue;
        };
        if capturer.is_none() {
            #[cfg(not(windows))]
            let result = remote_linux::Capturer::new_backend_in(
                cfg.monitor,
                cfg.scale,
                &cfg.backend,
                &cfg.environment,
                cfg.resolution,
            );
            #[cfg(windows)]
            let result = platform::Capturer::new(cfg.monitor, cfg.scale, cfg.resolution);
            match result {
                Ok(c) => capturer = Some(c),
                Err(e) => {
                    let _ = blocking_send(&tx, Err(("capture_error", e)));
                    break;
                }
            }
        }
        let tick = Instant::now();
        let frame = match capturer.as_mut().unwrap().frame() {
            Ok(f) => f,
            Err(e) => {
                let _ = blocking_send(&tx, Err(("capture_error", e)));
                break;
            }
        };
        let encoded = runtime.block_on(async {
            tokio::select! {
                biased;
                _ = tx.closed() => Ok(None),
                result = encoder.encode(&cfg, frame, credit) => result,
            }
        });
        match encoded {
            Ok(None) => (),
            Ok(Some(frame)) => {
                let Some(queued) = QueuedFrame::new(frame, bytes) else {
                    let _ = blocking_send(
                        &tx,
                        Err(("encoder_error", "Desktop frame too large".into())),
                    );
                    break;
                };
                if tx.try_send(Ok(queued)).is_err() {
                    break;
                }
            }
            Err(error) => {
                let _ = blocking_send(&tx, Err(("encoder_error", error)));
                break;
            }
        }
        next = tick + encoder.interval(&cfg);
    }
}
struct DesktopFrame {
    credit: OwnedSemaphorePermit,
    packet: Vec<u8>,
    size: Option<(u32, u32)>,
    format: Option<Value>,
    fallback: Option<String>,
}
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}
fn capture_rect(pixels: &[u8], width: u32, height: u32) -> Option<Rect> {
    if width == 0
        || height == 0
        || width as u64 * height as u64 > MAX_CAPTURE_PIXELS
        || pixels.len() as u64 != width as u64 * height as u64 * 4
    {
        return None;
    }
    Some(Rect {
        x: 0,
        y: 0,
        width,
        height,
    })
}
fn full_frame_damage(
    current: &[u8],
    previous: &[u8],
    width: u32,
    height: u32,
    full: bool,
) -> Option<Rect> {
    let rect = capture_rect(current, width, height)?;
    (full
        || current.len() != previous.len()
        || (current != previous
            && current
                .as_chunks::<4>()
                .0
                .iter()
                .zip(previous.as_chunks::<4>().0)
                // Capture providers may change the unused alpha/padding byte.
                .any(|(a, b)| a[..3] != b[..3])))
    .then_some(rect)
}
fn damage_rect(
    current: &[u8],
    previous: &[u8],
    width: u32,
    height: u32,
    full: bool,
) -> Option<Rect> {
    let rect = capture_rect(current, width, height)?;
    if full || current.len() != previous.len() {
        return Some(rect);
    }
    if current == previous {
        return None;
    }
    let (mut minx, mut miny, mut maxx, mut maxy) = (width, height, 0, 0);
    for y in 0..height {
        let start = (y * width * 4) as usize;
        let end = start + (width * 4) as usize;
        if current[start..end] == previous[start..end] {
            continue;
        }
        // Only the outermost changed pixels can expand the damage rectangle.
        // The fourth byte is padding on some capture providers.
        let mut row = current[start..end]
            .as_chunks::<4>()
            .0
            .iter()
            .zip(previous[start..end].as_chunks::<4>().0);
        let Some(left) = row.position(|(a, b)| a[..3] != b[..3]) else {
            continue;
        };
        let right = row
            .rposition(|(a, b)| a[..3] != b[..3])
            .map_or(left, |i| left + 1 + i);
        minx = minx.min(left as u32);
        maxx = maxx.max(right as u32);
        miny = miny.min(y);
        maxy = y;
    }
    (miny < height).then_some(Rect {
        x: minx,
        y: miny,
        width: maxx.saturating_sub(minx) + 1,
        height: maxy.saturating_sub(miny) + 1,
    })
}
/// Each capture worker owns its compressor and bounded scratch buffer. Input
/// rows are borrowed at their original pitch, including for offset rectangles.
struct JpegEncoder {
    compressor: turbojpeg::Compressor,
    buffer: Vec<u8>,
    quality: Option<u8>,
    buffer_limit: Option<JpegBufferLimit>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct JpegBufferLimit {
    width: u32,
    height: u32,
    subsamp: turbojpeg::Subsamp,
    bytes: usize,
}
impl JpegEncoder {
    fn new() -> Result<Self, String> {
        Ok(Self {
            compressor: turbojpeg::Compressor::new().map_err(|e| e.to_string())?,
            buffer: Vec::new(),
            quality: None,
            buffer_limit: None,
        })
    }

    fn encode_rect(
        &mut self,
        pixels: &[u8],
        stride: u32,
        r: Rect,
        quality: u8,
    ) -> Result<Vec<u8>, String> {
        let row_bytes = (stride as usize)
            .checked_mul(4)
            .filter(|&n| n > 0 && n <= i32::MAX as usize)
            .ok_or("Invalid desktop stride")?;
        if r.width == 0
            || r.height == 0
            || r.width > u16::MAX as u32
            || r.height > u16::MAX as u32
            || r.width as u64 * r.height as u64 > MAX_CAPTURE_PIXELS
            || !pixels.len().is_multiple_of(row_bytes)
            || r.x.checked_add(r.width).is_none_or(|n| n > stride)
            || r.y
                .checked_add(r.height)
                .is_none_or(|n| n as usize > pixels.len() / row_bytes)
        {
            return Err("Invalid desktop damage rectangle".into());
        }
        let quality = quality.clamp(10, 100);
        // Preserve the previous encoder's sampling at the same quality setting.
        let subsamp = if quality < 90 {
            turbojpeg::Subsamp::Sub2x2
        } else {
            turbojpeg::Subsamp::None
        };
        if self.quality != Some(quality) {
            // Native settings persist on the worker-owned compressor. Invalidate
            // the cache first so a partially failed update cannot leave it stale.
            self.quality = None;
            self.compressor
                .set_quality(quality as i32)
                .and_then(|()| self.compressor.set_subsamp(subsamp))
                .map_err(|e| e.to_string())?;
            self.quality = Some(quality);
        }
        let limit = match self.buffer_limit {
            Some(cached)
                if (cached.width, cached.height, cached.subsamp)
                    == (r.width, r.height, subsamp) =>
            {
                cached.bytes
            }
            _ => {
                let bytes =
                    turbojpeg::compressed_buf_len(r.width as usize, r.height as usize, subsamp)
                        .map_err(|e| e.to_string())?
                        .min(MAX_JPEG_BYTES - 16);
                self.buffer_limit = Some(JpegBufferLimit {
                    width: r.width,
                    height: r.height,
                    subsamp,
                    bytes,
                });
                bytes
            }
        };
        let start = r.y as usize * row_bytes + r.x as usize * 4;
        let jpeg = self.compress_bounded(
            turbojpeg::Image {
                pixels: &pixels[start..],
                width: r.width as usize,
                pitch: row_bytes,
                height: r.height as usize,
                format: turbojpeg::PixelFormat::BGRA,
            },
            limit,
        )?;
        let mut out = Vec::with_capacity(16 + jpeg.len());
        for n in [r.x, r.y, r.width, r.height] {
            out.extend_from_slice(&(n as i32).to_le_bytes());
        }
        out.extend_from_slice(jpeg);
        Ok(out)
    }

    fn compress_bounded(
        &mut self,
        image: turbojpeg::Image<&[u8]>,
        limit: usize,
    ) -> Result<&[u8], String> {
        if limit == 0 || limit > MAX_JPEG_BYTES - 16 {
            return Err("Invalid JPEG frame buffer limit".into());
        }
        let mut len = self
            .buffer
            .len()
            .max((image.width * image.height / 4).max(4096))
            .min(limit);
        loop {
            if len > self.buffer.capacity() {
                self.buffer
                    .try_reserve_exact(len - self.buffer.len())
                    .map_err(|e| e.to_string())?;
            }
            // Retain initialized scratch after a smaller damage rectangle, so
            // returning to a larger frame does not zero the same memory again.
            if self.buffer.len() < len {
                self.buffer.resize(len, 0);
            }
            // A borrowed output disables native reallocations, enforcing the
            // frame limit inside TurboJPEG rather than after compression.
            match self
                .compressor
                .compress_to_slice(image, &mut self.buffer[..len])
            {
                Ok(written) => return Ok(&self.buffer[..written]),
                Err(turbojpeg::Error::TurboJpegError(message))
                    if message == "Buffer passed to JPEG library is too small" =>
                {
                    if len == limit {
                        return Err("JPEG exceeds frame buffer limit (maximum 24 MiB)".into());
                    }
                    len = len.saturating_mul(2).min(limit);
                }
                Err(error) => return Err(error.to_string()),
            }
        }
    }
}
fn encode_rect(pixels: &[u8], stride: u32, r: Rect, quality: u8) -> Result<Vec<u8>, String> {
    JpegEncoder::new()?.encode_rect(pixels, stride, r, quality)
}

async fn screenshot(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    screenshot_for_state(state.remote, headers, query).await
}
async fn screenshot_for_state(
    state: Arc<RemoteState>,
    headers: HeaderMap,
    query: HashMap<String, String>,
) -> Result<Response, ApiError> {
    let permit = state
        .captures
        .clone()
        .try_acquire_owned()
        .map_err(|_| err(StatusCode::TOO_MANY_REQUESTS, CAPTURE_BUSY))?;
    let mut cfg = request_selection(&state, &headers, &query)?;
    resolve_selection(&state, &mut cfg).await?;
    if let Some(sid) = cfg
        .session_id
        .filter(|s| *s != crate::windows_agent::own_session_id())
    {
        let r = proxy_request(
            &state,
            sid,
            reqwest::Method::GET,
            &format!(
                "/screenshot?monitor={}&scale={}&quality={}",
                cfg.monitor, cfg.scale, cfg.quality
            ),
            None,
        )
        .await?;
        let status = r.status();
        let bytes = bounded_body(r, MAX_JPEG_BYTES).await?;
        return Ok((
            status,
            [
                ("Content-Type", "image/jpeg"),
                ("Cache-Control", "no-store"),
            ],
            bytes,
        )
            .into_response());
    }
    local_screenshot(cfg, Some(permit)).await
}
async fn local_screenshot(
    cfg: CaptureConfig,
    permit: Option<OwnedSemaphorePermit>,
) -> Result<Response, ApiError> {
    #[cfg(not(windows))]
    if cfg.backend == "gpu" {
        let quality = cfg.quality;
        let scale = cfg.scale;
        let data = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            remote_gpu::capture_jpeg(&remote_gpu::GpuCaptureConfig {
                card: cfg.environment.gpu_card.unwrap_or_else(|| "card0".into()),
                scale,
                quality,
            })
        })
        .await
        .map_err(|e| desktop_error(e.to_string()))?
        .map_err(desktop_error)?;
        return Ok((
            [
                ("Content-Type", "image/jpeg"),
                ("Cache-Control", "no-store"),
            ],
            Bytes::from(data),
        )
            .into_response());
    }
    let data = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        #[cfg(not(windows))]
        let mut c = remote_linux::Capturer::new_backend_in(
            cfg.monitor,
            cfg.scale,
            &cfg.backend,
            &cfg.environment,
            None,
        )?;
        #[cfg(windows)]
        let mut c = platform::Capturer::new(cfg.monitor, cfg.scale, None)?;
        let (pixels, w, h) = c.frame()?;
        encode_rect(
            pixels,
            w,
            Rect {
                x: 0,
                y: 0,
                width: w,
                height: h,
            },
            cfg.quality,
        )
    })
    .await
    .map_err(|e| desktop_error(e.to_string()))?
    .map_err(desktop_error)?;
    Ok((
        [
            ("Content-Type", "image/jpeg"),
            ("Cache-Control", "no-store"),
        ],
        Bytes::from(data).slice(16..),
    )
        .into_response())
}
#[cfg(any(windows, test))]
fn named_key(name: &str) -> Option<u16> {
    match name {
        "Enter" => Some(0x0D),
        "Backspace" => Some(8),
        "Tab" => Some(9),
        "Escape" | "Esc" => Some(0x1B),
        "ArrowUp" => Some(0x26),
        "ArrowDown" => Some(0x28),
        "ArrowLeft" => Some(0x25),
        "ArrowRight" => Some(0x27),
        "Delete" => Some(0x2E),
        "Insert" => Some(0x2D),
        "Home" => Some(0x24),
        "End" => Some(0x23),
        "PageUp" => Some(0x21),
        "PageDown" => Some(0x22),
        "Control" => Some(0x11),
        "Shift" => Some(0x10),
        "Alt" | "AltGraph" => Some(0x12),
        "Meta" | "OS" => Some(0x5B),
        "Space" | "Spacebar" => Some(0x20),
        "CapsLock" => Some(0x14),
        "NumLock" => Some(0x90),
        "ScrollLock" => Some(0x91),
        "Pause" => Some(0x13),
        "PrintScreen" => Some(0x2C),
        "ContextMenu" => Some(0x5D),
        _ => name
            .strip_prefix('F')
            .and_then(|n| n.parse::<u16>().ok())
            .filter(|n| (1..=24).contains(n))
            .map(|n| 0x6F + n),
    }
}
#[cfg(any(windows, test))]
fn virtual_key(vk: u16, released: bool) -> (u16, u16, u32) {
    // These keys live on the extended keypad. Without EXTENDEDKEY, applications
    // can interpret navigation as the numeric keypad (or ignore it entirely).
    let extended = matches!(vk, 0x21..=0x28 | 0x2C..=0x2E | 0x5B..=0x5D | 0x6F | 0x90);
    (vk, 0, u32::from(extended) | if released { 2 } else { 0 })
}
#[cfg(any(windows, test))]
fn unicode_keys(text: &str) -> Vec<(u16, u16, u32)> {
    // Send complete UTF-16 pairs, including surrogate pairs and decomposed
    // Vietnamese marks, in one SendInput call to prevent interleaving.
    text.encode_utf16()
        .flat_map(|scan| [(0, scan, 4), (0, scan, 4 | 2)])
        .collect()
}
fn validate_action(v: &Value) -> Result<(), ApiError> {
    if !v.is_object() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "Input action must be a JSON object",
        ));
    }
    validate_desktop_target(v)?;
    let action = v["action"]
        .as_str()
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "Missing input action"))?;
    match action {
        "key" | "text" => {
            let field = if action == "text" { "text" } else { "key" };
            let text = v[field]
                .as_str()
                .ok_or_else(|| err(StatusCode::BAD_REQUEST, format!("{field} must be a string")))?;
            if text.is_empty() || text.len() > MAX_TEXT_BYTES || text.contains('\0') {
                return Err(err(
                    StatusCode::BAD_REQUEST,
                    "Keyboard text must contain 1–4096 bytes without NUL",
                ));
            }
        }
        "mousedown" | "mouseup" | "mousemove" | "click" => {
            if let Some(button) = v.get("button")
                && !matches!(button.as_str(), Some("left" | "right" | "middle"))
            {
                return Err(err(StatusCode::BAD_REQUEST, "Unsupported mouse button"));
            }
            for field in ["x_percent", "y_percent"] {
                if v.get(field)
                    .is_some_and(|n| number(n).is_none_or(|n| !n.is_finite()))
                {
                    return Err(err(
                        StatusCode::BAD_REQUEST,
                        "Pointer coordinates must be finite numbers",
                    ));
                }
            }
        }
        "scroll" => {
            if v.get("delta")
                .is_none_or(|n| number(n).is_none_or(|n| !n.is_finite()))
            {
                return Err(err(
                    StatusCode::BAD_REQUEST,
                    "Scroll delta must be a finite number",
                ));
            }
        }
        _ => return Err(err(StatusCode::BAD_REQUEST, "Unsupported input action")),
    }
    Ok(())
}
async fn bounded_body(response: reqwest::Response, limit: usize) -> Result<Bytes, ApiError> {
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(desktop_error(
            "Session response exceeds memory limit".into(),
        ));
    }
    let mut chunks = response.bytes_stream();
    let mut body = Vec::new();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|e| desktop_error(e.to_string()))?;
        if body.len().saturating_add(chunk.len()) > limit {
            return Err(desktop_error(
                "Session response exceeds memory limit".into(),
            ));
        }
        body.extend_from_slice(&chunk)
    }
    Ok(Bytes::from(body))
}
async fn action(
    State(state): State<AppState>,
    axum::Extension(lease): axum::Extension<crate::auth::SessionLease>,
    headers: HeaderMap,
    Json(mut data): Json<Value>,
) -> Result<Response, ApiError> {
    validate_action(&data)?;
    let revoked = state.remote.input_revoked.subscribe();
    let key = browser_key(&headers);
    let mut cfg = selection_for_key(&state.remote, &key);
    if !cfg.allow_input {
        return Err(err(
            StatusCode::FORBIDDEN,
            "Remote input is disabled in remote_desktop.allow_input",
        ));
    }
    // Each queued keyboard request carries the desktop that was selected when
    // it was created, so switching sessions cannot redirect an older keystroke.
    cfg.update(&data);
    resolve_selection(&state.remote, &mut cfg).await?;
    if revoked.has_changed().unwrap_or(true) {
        return Err(err(StatusCode::FORBIDDEN, "Remote input was disabled"));
    }
    data["monitor"] = json!(cfg.monitor);
    data["input_backend"] = json!(cfg.backend);
    data["allow_input"] = json!(true);
    remote_input::http_action(state.remote, key, cfg, data, lease, revoked).await
}
async fn execute_desktop_input(
    state: Arc<RemoteState>,
    cfg: CaptureConfig,
    mut data: Value,
    trusted_agent: bool,
) -> Result<(), ApiError> {
    validate_action(&data)?;
    let allow_input = if trusted_agent {
        cfg.allow_input
    } else {
        state
            .desktop_config
            .lock()
            .map(|c| c.allow_input)
            .unwrap_or(false)
    };
    if !allow_input {
        return Err(err(
            StatusCode::FORBIDDEN,
            "Remote input is disabled in remote_desktop.allow_input",
        ));
    }
    let permit = if trusted_agent && data["action"] == "mouseup" {
        // An accepted press needs its release even during a clipboard burst.
        tokio::time::timeout(
            Duration::from_secs(3),
            state.desktop_operations.clone().acquire_owned(),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| {
            err(
                StatusCode::TOO_MANY_REQUESTS,
                "Desktop input and clipboard are busy",
            )
        })?
    } else {
        desktop_operation(&state)?
    };
    data["monitor"] = json!(cfg.monitor);
    data["input_backend"] = json!(cfg.backend);
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        #[cfg(not(windows))]
        return remote_linux::action_in(&data, &cfg.environment);
        #[cfg(windows)]
        platform::action(&data)
    })
    .await
    .map_err(|e| desktop_error(e.to_string()))?
    .map_err(desktop_error)
}

async fn rdp_settings(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let c = state.remote.desktop_config.lock().map_err(|_| {
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Remote settings lock poisoned",
        )
    })?;
    Ok(Json(serde_json::to_value(&*c)?))
}

async fn update_rdp_settings(
    State(state): State<AppState>,
    Json(value): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    if !value.is_object() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "Remote settings must be an object",
        ));
    }
    if value.get("allow_power").is_some() {
        return Err(err(
            StatusCode::FORBIDDEN,
            "Power permission is configured locally",
        ));
    }
    let _write = state.remote.settings_write.lock().map_err(|_| {
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Remote settings lock poisoned",
        )
    })?;
    let mut cfg = config::load(&state.root).map_err(ApiError::from)?;
    // Start from the effective runtime config (disk values plus CLI overrides)
    // so a partial settings update cannot silently revoke a flag such as
    // --allow-remote-input that the settings GET also reports as enabled.
    cfg.remote_desktop = state
        .remote
        .desktop_config
        .lock()
        .map_err(|_| {
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Remote settings lock poisoned",
            )
        })?
        .clone();
    let update = |name: &str, current: &mut String, allowed: &[&str]| -> Result<(), ApiError> {
        if let Some(value) = value.get(name) {
            let value = value
                .as_str()
                .ok_or_else(|| err(StatusCode::BAD_REQUEST, format!("{name} must be a string")))?;
            if !allowed.contains(&value) {
                return Err(err(StatusCode::BAD_REQUEST, format!("Unsupported {name}")));
            }
            *current = value.to_owned();
        }
        Ok(())
    };
    update(
        "backend",
        &mut cfg.remote_desktop.backend,
        &["auto", "x11", "wayland", "gpu", "windows"],
    )?;
    update(
        "codec",
        &mut cfg.remote_desktop.codec,
        config::REMOTE_CODECS,
    )?;
    update(
        "encoder",
        &mut cfg.remote_desktop.encoder,
        config::REMOTE_ENCODERS,
    )?;
    update(
        "preset",
        &mut cfg.remote_desktop.preset,
        config::REMOTE_PRESETS,
    )?;
    if let Some(n) = value.get("fps").and_then(number) {
        if !n.is_finite() {
            return Err(err(StatusCode::BAD_REQUEST, "fps must be finite"));
        }
        cfg.remote_desktop.fps = n.clamp(1., config::MAX_REMOTE_FPS as f64) as u32;
    }
    if let Some(n) = value.get("quality").and_then(number) {
        if !n.is_finite() {
            return Err(err(StatusCode::BAD_REQUEST, "quality must be finite"));
        }
        cfg.remote_desktop.quality = n.clamp(10., 100.) as u8;
    }
    if let Some(n) = value.get("scale").and_then(number) {
        if !n.is_finite() {
            return Err(err(StatusCode::BAD_REQUEST, "scale must be finite"));
        }
        cfg.remote_desktop.scale = n.clamp(0.1, 1.);
    }
    for (name, current) in [
        ("allow_input", &mut cfg.remote_desktop.allow_input),
        ("fast_mode", &mut cfg.remote_desktop.fast_mode),
        ("turbo_mode", &mut cfg.remote_desktop.turbo_mode),
    ] {
        if let Some(value) = value.get(name) {
            *current = value
                .as_bool()
                .ok_or_else(|| err(StatusCode::BAD_REQUEST, format!("{name} must be a boolean")))?;
        }
    }
    cfg.remote_desktop
        .validate()
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    // The server settings API writes the same JSON file. Merge only this
    // section under the shared config lock so neither update loses the other.
    config::update(&state.root, |persisted| {
        // An operator may have edited the local opt-in since startup. Never
        // undo that change or activate it with an unrelated browser save.
        let allow_power = persisted.remote_desktop.allow_power;
        persisted.remote_desktop = cfg.remote_desktop.clone();
        persisted.remote_desktop.allow_power = allow_power;
        Ok(())
    })
    .map_err(ApiError::from)?;
    {
        let mut current = state.remote.desktop_config.lock().map_err(|_| {
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Remote settings lock poisoned",
            )
        })?;
        let revoke = current.allow_input && !cfg.remote_desktop.allow_input;
        *current = cfg.remote_desktop.clone();
        if revoke {
            state.remote.input_revoked.send_replace(());
        }
    }
    let mut response = serde_json::to_value(&cfg.remote_desktop)?;
    response["status"] = json!("ok");
    Ok(Json(response))
}

async fn rdp_capabilities(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let mut cfg = request_selection(&state.remote, &headers, &query)?;
    resolve_selection(&state.remote, &mut cfg).await?;
    let video = state
        .remote
        .video_capabilities
        .get_or_init(remote_h264::capabilities)
        .await
        .clone();
    #[cfg(not(windows))]
    let sources = state
        .remote
        .discovery
        .sources(&state.remote.desktop_environment, false)
        .await
        .map_err(desktop_error)?;
    let value = tokio::task::spawn_blocking(move || {
        #[cfg(not(windows))]
        let mut value = {
            let mut value = remote_linux::capabilities_in(&cfg.environment);
            for backend in ["x11", "wayland", "gpu"] {
                value["capture"][backend] = json!(sources.iter().any(|source| source.environment.backend == backend && cfg.source.as_ref().is_none_or(|id| &source.id == id)));
            }
            value
        };
        #[cfg(windows)]
        let mut value = {
            let _ = cfg;
            json!({"platform":"windows","capture":{"windows":true,"gpu":false},"input":{"windows":true},"clipboard":{"windows":true}})
        };
        value["input_ws"] = json!(true);
        value["frame_ack"] = json!(true);
        value["frame_window"] = json!(FRAME_ACK_WINDOW);
        value["max_in_flight_bytes"] = json!(FRAME_BYTE_BUDGET);
        value["desktop_ping"] = json!(true);
        value["refresh"] = json!(true);
        value["codecs"] = json!([{"codec":"jpeg","encoder":"builtin","codec_string":"","hardware":false,"device":"cpu","presets":[],"default_preset":"auto"}]);
        if let Some(encoders) = video["encoders"].as_array() {
            value["codecs"].as_array_mut().unwrap().extend(encoders.iter().cloned());
        }
        value["h264"] = video;
        value["video_protocol"] = json!(1);
        value["max_frame_bytes"] = json!(MAX_JPEG_BYTES);
        value["video_framing"] = json!({"header_bytes":16,"rectangle":"four signed int32 little-endian x,y,width,height","h264":"one full-frame Annex B access unit per binary message; x=y=0; inline SPS/PPS on every IDR","metadata":"desktop_format immediately precedes its binary frame","timestamp_unit":"microseconds","encoder_aliases":{"auto":"rust","cpu":"rust","rust":"built-in pure-Rust CPU","libx264":"optional FFmpeg CPU","gpu":"try NVENC, QSV, then platform AMF/VAAPI; never CPU"},"fallback":"codec_fallback JSON then desktop_format codec=jpeg and existing JPEG rectangle protocol"});
        value
    }).await.map_err(|e| desktop_error(e.to_string()))?;
    Ok(Json(value))
}

fn desktop_operation(state: &RemoteState) -> Result<OwnedSemaphorePermit, ApiError> {
    state
        .desktop_operations
        .clone()
        .try_acquire_owned()
        .map_err(|_| {
            err(
                StatusCode::TOO_MANY_REQUESTS,
                "Desktop input and clipboard are busy",
            )
        })
}
fn clipboard_response(result: Result<String, String>) -> Response {
    // Clipboard support may disappear when a compositor/session stops. Report
    // this as a capability so clients stop polling instead of logging 501s.
    match result {
        Ok(text) if text.len() <= MAX_CLIPBOARD_BYTES => {
            Json(json!({"text":text,"available":true})).into_response()
        }
        Ok(_) => Json(json!({"text":"","available":false,"error":"Clipboard exceeds 4 MiB."}))
            .into_response(),
        Err(error) => Json(json!({"text":"","available":false,"error":error})).into_response(),
    }
}
// Acquire before JSON extraction, so concurrent large writes cannot all
// allocate their encoded body before the desktop worker limit applies.
async fn clipboard_response_limits(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<Response, ApiError> {
    static WRITES: Semaphore = Semaphore::const_new(2);
    let _slot = if request.method() == axum::http::Method::POST {
        Some(
            WRITES
                .try_acquire()
                .map_err(|_| err(StatusCode::TOO_MANY_REQUESTS, "Clipboard is busy"))?,
        )
    } else {
        None
    };
    let mut response = tokio::time::timeout(Duration::from_secs(20), next.run(request))
        .await
        .map_err(|_| err(StatusCode::REQUEST_TIMEOUT, "Clipboard request timed out"))?;
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

// An omitted destination inherits the viewer's selection, but an explicit
// null resets it. Ignore unrelated fields without building a JSON tree.
fn provided<'de, T: serde::Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(serde::Deserialize)]
struct ClipboardWrite {
    text: String,
    monitor: Option<u32>,
    #[serde(default, deserialize_with = "provided")]
    session_id: Option<Option<u32>>,
    #[serde(default, deserialize_with = "provided")]
    source: Option<Option<String>>,
}

impl ClipboardWrite {
    fn apply_target(&self, cfg: &mut CaptureConfig) -> Result<(), ApiError> {
        if let Some(monitor) = self.monitor {
            if !(1..=256).contains(&monitor) {
                return Err(err(StatusCode::BAD_REQUEST, "Invalid monitor number"));
            }
            cfg.monitor = monitor as usize;
        }
        if let Some(session) = self.session_id {
            if session.is_some_and(|id| !(1..=47535).contains(&id)) {
                return Err(err(StatusCode::BAD_REQUEST, "Invalid desktop session ID"));
            }
            cfg.session_id = session;
        }
        if let Some(source) = &self.source {
            if source.as_ref().is_some_and(|s| s.len() > 256) {
                return Err(err(StatusCode::BAD_REQUEST, "Invalid desktop source"));
            }
            cfg.source = source.clone().filter(|s| !s.is_empty());
            cfg.resolved_source = None;
        }
        Ok(())
    }
}

async fn clipboard_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let mut cfg = request_selection(&state.remote, &headers, &query)?;
    resolve_selection(&state.remote, &mut cfg).await?;
    if let Some(sid) = cfg
        .session_id
        .filter(|s| *s != crate::windows_agent::own_session_id())
    {
        return proxy_json(&state.remote, sid, reqwest::Method::GET, "/clipboard", None).await;
    }
    let permit = desktop_operation(&state.remote)?;
    #[cfg(not(windows))]
    {
        let result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            remote_linux::clipboard_get_in(&cfg.environment)
        })
        .await
        .map_err(|e| desktop_error(e.to_string()))?;
        Ok(clipboard_response(result))
    }
    #[cfg(windows)]
    local_clipboard_get(permit).await
}
async fn local_clipboard_get(permit: OwnedSemaphorePermit) -> Result<Response, ApiError> {
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        platform::clipboard_get()
    })
    .await
    .map_err(|e| desktop_error(e.to_string()))?;
    Ok(clipboard_response(result))
}
async fn clipboard_set(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(data): Json<ClipboardWrite>,
) -> Result<Response, ApiError> {
    let mut cfg = selection(&state.remote, &headers);
    if !cfg.allow_input {
        return Err(err(StatusCode::FORBIDDEN, "Remote input is disabled"));
    }
    data.apply_target(&mut cfg)?;
    let text = clipboard_text(data.text)?;
    resolve_selection(&state.remote, &mut cfg).await?;
    if !capture_config(&state.remote).allow_input {
        return Err(err(StatusCode::FORBIDDEN, "Remote input is disabled"));
    }
    if let Some(sid) = cfg
        .session_id
        .filter(|s| *s != crate::windows_agent::own_session_id())
    {
        return proxy_json(
            &state.remote,
            sid,
            reqwest::Method::POST,
            "/clipboard",
            Some(json!({"text":text})),
        )
        .await;
    }
    let permit = desktop_operation(&state.remote)?;
    #[cfg(not(windows))]
    {
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            remote_linux::clipboard_set_in(&text, &cfg.environment)
        })
        .await
        .map_err(|e| desktop_error(e.to_string()))?
        .map_err(desktop_error)?;
        Ok(Json(json!({"status":"ok"})).into_response())
    }
    #[cfg(windows)]
    local_clipboard_set(text, permit).await
}
fn clipboard_text(text: String) -> Result<String, ApiError> {
    if text.len() > MAX_CLIPBOARD_BYTES {
        return Err(err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Clipboard text exceeds 4 MiB",
        ));
    }
    if text.contains('\0') {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "Clipboard text cannot contain NUL",
        ));
    }
    Ok(text)
}
async fn local_clipboard_set(
    text: String,
    permit: OwnedSemaphorePermit,
) -> Result<Response, ApiError> {
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        platform::clipboard_set(&text)
    })
    .await
    .map_err(|e| desktop_error(e.to_string()))?
    .map_err(desktop_error)?;
    Ok(Json(json!({"status":"ok"})).into_response())
}
async fn audio(
    State(state): State<AppState>,
    axum::Extension(lease): axum::Extension<crate::auth::SessionLease>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    // Concurrent tabs share a login, but may be viewing different Windows sessions.
    let cfg = request_selection(&state.remote, &headers, &query)?;
    let response = tokio::select! {
        biased;
        _ = lease.clone().revoked() => return Err(err(StatusCode::UNAUTHORIZED, "Session expired")),
        result = tokio::time::timeout(Duration::from_secs(15), open_audio(&state.remote, cfg.session_id)) => {
            result.map_err(|_| desktop_error("Audio initialization timed out".into()))??
        }
    };
    Ok(session_audio(response, lease, Duration::from_secs(10)))
}

// A blocked HTTP writer may stop polling its body altogether. Keep the device
// or agent response in a separate task so revocation and timeouts still drop
// the upstream stream and its permit, even with a full socket buffer.
fn session_audio(response: Response, lease: crate::auth::SessionLease, idle: Duration) -> Response {
    let (parts, body) = response.into_parts();
    let (tx, rx) = mpsc::channel(1);
    tokio::spawn(lease.clone().run_until_revoked(async move {
        let mut source = body.into_data_stream();
        loop {
            let next = tokio::select! {
                _ = tx.closed() => return,
                next = tokio::time::timeout(idle, source.next()) => next,
            };
            let Ok(Some(chunk)) = next else { return };
            if !matches!(tokio::time::timeout(idle, tx.send(chunk)).await, Ok(Ok(()))) {
                return;
            }
        }
    }));
    // Also discard the single buffered chunk if the user has logged out.
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|chunk| (chunk, rx))
    })
    .take_until(lease.revoked());
    Response::from_parts(parts, Body::from_stream(stream))
}

async fn open_audio(state: &RemoteState, session_id: Option<u32>) -> Result<Response, ApiError> {
    let permit = state
        .audio_streams
        .clone()
        .try_acquire_owned()
        .map_err(|_| {
            err(
                StatusCode::TOO_MANY_REQUESTS,
                "Maximum two audio streams at once",
            )
        })?;
    if let Some(sid) = session_id.filter(|s| *s != crate::windows_agent::own_session_id()) {
        let (port, token) = agent(state, sid).await?;
        let request = state
            .stream_client
            .get(format!("http://127.0.0.1:{port}/audio"))
            .header("X-Winmng-Agent-Token", token);
        let resp = tokio::time::timeout(Duration::from_secs(8), request.send())
            .await
            .map_err(|_| desktop_error("Session audio initialization timed out".into()))?
            .map_err(|e| desktop_error(e.to_string()))?;
        let status = resp.status();
        return Ok((
            status,
            [
                ("Content-Type", "audio/raw"),
                ("X-Accel-Buffering", "no"),
                ("Cache-Control", "no-store"),
                ("X-Audio-Sample-Rate", "44100"),
                ("X-Audio-Channels", "2"),
            ],
            Body::from_stream(futures_util::stream::unfold(
                (resp.bytes_stream(), permit),
                |(mut stream, permit)| async move {
                    stream.next().await.map(|chunk| (chunk, (stream, permit)))
                },
            )),
        )
            .into_response());
    }
    local_audio(Some(permit)).await
}
async fn local_audio(permit: Option<OwnedSemaphorePermit>) -> Result<Response, ApiError> {
    let (tx, rx) = mpsc::channel::<Result<Vec<u8>, std::io::Error>>(4);
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        platform::audio(tx, ready_tx)
    });
    tokio::time::timeout(Duration::from_secs(5), ready_rx)
        .await
        .map_err(|_| desktop_error("Audio device initialization timed out".into()))?
        .map_err(|_| desktop_error("Audio thread stopped".into()))?
        .map_err(desktop_error)?;
    let stream =
        futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) });
    Ok((
        [
            ("Content-Type", "audio/raw"),
            ("X-Accel-Buffering", "no"),
            ("Cache-Control", "no-store"),
            ("X-Audio-Sample-Rate", "44100"),
            ("X-Audio-Channels", "2"),
        ],
        Body::from_stream(stream),
    )
        .into_response())
}
pub fn start_agents(state: &Arc<RemoteState>) {
    if !cfg!(windows) {
        return;
    }
    let weak = Arc::downgrade(state);
    tokio::spawn(async move {
        loop {
            if STOPPING.load(Ordering::Acquire) {
                break;
            }
            let Some(state) = weak.upgrade() else { break };
            let sessions = tokio::task::spawn_blocking(crate::windows_agent::sessions)
                .await
                .unwrap_or_default();
            for session in sessions {
                if crate::windows_agent::session_controllable(&session)
                    && let Some(sid) = session["session_id"].as_u64().filter(|s| *s <= 47535)
                    && sid as u32 != crate::windows_agent::own_session_id()
                    && let Err(e) = agent(&state, sid as u32).await
                {
                    eprintln!("Session {sid} capture agent: {}", e.1)
                }
            }
            drop(state);
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    });
}
pub fn stop_agents() {
    STOPPING.store(true, Ordering::Release);
    crate::windows_agent::stop_agents()
}
/// Agent mode intentionally has its own loopback router and never serves the
/// manager's files or API. Every request requires the launcher's random token.
pub async fn agent_main(
    sid: u32,
    token: String,
    port: u16,
    parent_pid: Option<u32>,
) -> Result<(), Box<dyn std::error::Error>> {
    if !cfg!(windows) {
        return Err("Session agents require Windows".into());
    }
    if sid == 0
        || sid > 47535
        || !(32..=256).contains(&token.len())
        || !token.chars().all(|c| c.is_ascii_hexdigit())
    {
        return Err("Invalid session-agent arguments".into());
    }
    if let Some(parent_pid) = parent_pid {
        if parent_pid == 0 || parent_pid == std::process::id() {
            return Err("Invalid session-agent parent process".into());
        }
        // A Task Scheduler-launched agent is not our process-tree child. The
        // server owns its lifetime through the parent manager: exit as soon as
        // that manager disappears so a stopped server cannot leave an agent.
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                if !crate::windows_agent::process_is_running(parent_pid) {
                    std::process::exit(0);
                }
            }
        });
    }
    let state = Arc::new(RemoteState::new(Path::new(".")));
    let router = agent_router(state, token);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    axum::serve(listener, router).await?;
    Ok(())
}
fn agent_router(state: Arc<RemoteState>, auth_token: String) -> Router {
    Router::new()
        .route("/health", get(|| async { StatusCode::NO_CONTENT }))
        .route("/ws/rdp", get(agent_rdp))
        .route("/ws/rdp/input", get(agent_rdp_input))
        .route("/action", post(agent_action))
        .route(
            "/clipboard",
            get(agent_clipboard_get)
                .post(agent_clipboard_set)
                .layer(axum::extract::DefaultBodyLimit::max(MAX_CLIPBOARD_JSON))
                .layer(axum::middleware::from_fn(clipboard_response_limits)),
        )
        .route("/audio", get(agent_audio))
        .route("/screenshot", get(agent_screenshot))
        .layer(axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let token = auth_token.clone();
                async move {
                    let header = request
                        .headers()
                        .get("X-Winmng-Agent-Token")
                        .and_then(|v| v.to_str().ok());
                    let query = request
                        .uri()
                        .query()
                        .and_then(|q| q.split('&').find_map(|p| p.strip_prefix("token=")));
                    if header != Some(token.as_str()) && query != Some(token.as_str()) {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    next.run(request).await
                }
            },
        ))
        .with_state(state)
}
async fn agent_rdp(State(state): State<Arc<RemoteState>>, ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(64 * 1024)
        .on_upgrade(move |ws| rdp_socket(ws, state, "agent".into(), true))
}
async fn agent_rdp_input(State(state): State<Arc<RemoteState>>, ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(64 * 1024)
        .on_upgrade(move |ws| rdp_input_socket(ws, state, "agent".into(), true))
}
async fn agent_screenshot(
    State(state): State<Arc<RemoteState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let mut cfg = CaptureConfig::default();
    cfg.update(&json!({"monitor":query.get("monitor"),"scale":query.get("scale"),"quality":query.get("quality")}));
    let permit = state
        .captures
        .clone()
        .try_acquire_owned()
        .map_err(|_| err(StatusCode::TOO_MANY_REQUESTS, CAPTURE_BUSY))?;
    local_screenshot(cfg, Some(permit)).await
}
async fn agent_action(
    State(state): State<Arc<RemoteState>>,
    Json(data): Json<Value>,
) -> Result<Response, ApiError> {
    if !data
        .get("allow_input")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err(err(StatusCode::FORBIDDEN, "Remote input is disabled"));
    }
    let mut cfg = capture_config(&state);
    cfg.update(&data);
    cfg.allow_input = true;
    execute_desktop_input(state, cfg, data, true).await?;
    Ok(Json(json!({"status":"ok"})).into_response())
}
async fn agent_audio(State(state): State<Arc<RemoteState>>) -> Result<Response, ApiError> {
    local_audio(Some(
        state
            .audio_streams
            .clone()
            .try_acquire_owned()
            .map_err(|_| {
                err(
                    StatusCode::TOO_MANY_REQUESTS,
                    "Maximum two audio streams at once",
                )
            })?,
    ))
    .await
}
async fn agent_clipboard_get(State(state): State<Arc<RemoteState>>) -> Result<Response, ApiError> {
    local_clipboard_get(desktop_operation(&state)?).await
}
async fn agent_clipboard_set(
    State(state): State<Arc<RemoteState>>,
    Json(data): Json<ClipboardWrite>,
) -> Result<Response, ApiError> {
    local_clipboard_set(clipboard_text(data.text)?, desktop_operation(&state)?).await
}

#[derive(Clone, Copy, Debug)]
struct Monitor {
    left: i32,
    top: i32,
    width: u32,
    height: u32,
}
#[cfg(not(windows))]
mod platform {
    use super::*;
    pub fn clipboard_get() -> Result<String, String> {
        remote_linux::clipboard_get()
    }
    pub fn clipboard_set(value: &str) -> Result<(), String> {
        remote_linux::clipboard_set(value)
    }
    pub fn audio(
        sender: mpsc::Sender<Result<Vec<u8>, std::io::Error>>,
        ready: tokio::sync::oneshot::Sender<Result<(), String>>,
    ) {
        remote_linux::audio(sender, ready);
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        ffi::c_void,
        mem::{size_of, zeroed},
        ptr::{null, null_mut},
        sync::OnceLock,
    };
    type Handle = *mut c_void;
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct WinRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    struct MonitorInfo {
        size: u32,
        monitor: WinRect,
        work: WinRect,
        flags: u32,
    }
    #[repr(C)]
    struct BitmapInfo {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bits: u16,
        compression: u32,
        image_size: u32,
        xppm: i32,
        yppm: i32,
        used: u32,
        important: u32,
        colors: [u32; 1],
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MouseInput {
        x: i32,
        y: i32,
        data: u32,
        flags: u32,
        time: u32,
        extra: usize,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct KeyboardInput {
        vk: u16,
        scan: u16,
        flags: u32,
        time: u32,
        extra: usize,
    }
    #[repr(C)]
    union InputData {
        mouse: MouseInput,
        key: KeyboardInput,
    }
    #[repr(C)]
    struct Input {
        kind: u32,
        data: InputData,
    }
    #[repr(C)]
    struct PointerInfo {
        kind: u32,
        id: u32,
        frame: u32,
        flags: u32,
        device: Handle,
        target: Handle,
        pixel: Point,
        himetric: Point,
        pixel_raw: Point,
        himetric_raw: Point,
        time: u32,
        history: u32,
        input: u32,
        keys: u32,
        performance: u64,
        button: u32,
    }
    #[repr(C)]
    struct TouchInfo {
        pointer: PointerInfo,
        flags: u32,
        mask: u32,
        contact: WinRect,
        contact_raw: WinRect,
        orientation: u32,
        pressure: u32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetDC(window: Handle) -> Handle;
        fn CreateWindowExW(
            style: u32,
            class: *const u16,
            name: *const u16,
            window_style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: Handle,
            menu: Handle,
            instance: Handle,
            param: *mut c_void,
        ) -> Handle;
        fn DestroyWindow(window: Handle) -> i32;
        fn ReleaseDC(window: Handle, dc: Handle) -> i32;
        fn EnumDisplayMonitors(
            dc: Handle,
            clip: *const WinRect,
            callback: Option<unsafe extern "system" fn(Handle, Handle, *mut WinRect, isize) -> i32>,
            data: isize,
        ) -> i32;
        fn GetMonitorInfoW(monitor: Handle, info: *mut MonitorInfo) -> i32;
        fn SetProcessDPIAware() -> i32;
        fn SetCursorPos(x: i32, y: i32) -> i32;
        fn SendInput(count: u32, input: *const Input, size: i32) -> u32;
        fn InitializeTouchInjection(count: u32, feedback: u32) -> i32;
        fn InjectTouchInput(count: u32, contacts: *const TouchInfo) -> i32;
        fn OpenClipboard(owner: Handle) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn GetClipboardData(format: u32) -> Handle;
        fn SetClipboardData(format: u32, data: Handle) -> Handle;
    }
    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateCompatibleDC(dc: Handle) -> Handle;
        fn DeleteDC(dc: Handle) -> i32;
        fn CreateDIBSection(
            dc: Handle,
            info: *const BitmapInfo,
            usage: u32,
            bits: *mut *mut c_void,
            section: Handle,
            offset: u32,
        ) -> Handle;
        fn SelectObject(dc: Handle, object: Handle) -> Handle;
        fn DeleteObject(object: Handle) -> i32;
        fn BitBlt(
            dest: Handle,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            source: Handle,
            source_x: i32,
            source_y: i32,
            operation: u32,
        ) -> i32;
        fn GdiFlush() -> i32;
        fn SetStretchBltMode(dc: Handle, mode: i32) -> i32;
        fn StretchBlt(
            dest: Handle,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            source: Handle,
            source_x: i32,
            source_y: i32,
            source_width: i32,
            source_height: i32,
            operation: u32,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> Handle;
        fn GlobalFree(h: Handle) -> Handle;
        fn GlobalLock(h: Handle) -> *mut c_void;
        fn GlobalUnlock(h: Handle) -> i32;
        fn GlobalSize(h: Handle) -> usize;
    }
    fn winerror(context: &str) -> String {
        format!("{context}: {}", std::io::Error::last_os_error())
    }
    #[cfg(test)]
    mod abi_tests {
        use super::*;
        #[test]
        fn ffi_layouts_match_windows_headers() {
            assert_eq!(size_of::<BitmapInfo>(), 44);
            assert_eq!(size_of::<WaveFormat>(), 18);
            if cfg!(target_pointer_width = "64") {
                assert_eq!(size_of::<Input>(), 40);
                assert_eq!(size_of::<PointerInfo>(), 96);
                assert_eq!(size_of::<TouchInfo>(), 144);
                assert_eq!(size_of::<WaveHeader>(), 48);
            }
        }
    }
    pub fn monitors() -> Result<Vec<Monitor>, String> {
        static DPI: OnceLock<()> = OnceLock::new();
        DPI.get_or_init(|| unsafe {
            SetProcessDPIAware();
        });
        unsafe extern "system" fn callback(
            m: Handle,
            _: Handle,
            _: *mut WinRect,
            data: isize,
        ) -> i32 {
            let mut info: MonitorInfo = unsafe { zeroed() };
            info.size = size_of::<MonitorInfo>() as u32;
            if unsafe { GetMonitorInfoW(m, &mut info) } != 0 {
                let r = info.monitor;
                let (w, h) = (r.right - r.left, r.bottom - r.top);
                if w > 0 && h > 0 {
                    unsafe { &mut *(data as *mut Vec<Monitor>) }.push(Monitor {
                        left: r.left,
                        top: r.top,
                        width: w as u32,
                        height: h as u32,
                    });
                }
            }
            1
        }
        let mut monitors = Vec::new();
        if unsafe {
            EnumDisplayMonitors(
                null_mut(),
                null(),
                Some(callback),
                &mut monitors as *mut _ as isize,
            )
        } == 0
        {
            return Err(winerror("EnumDisplayMonitors"));
        }
        if monitors.is_empty() {
            Err("The current Windows desktop has no attached displays".into())
        } else {
            Ok(monitors)
        }
    }
    pub struct Capturer {
        screen: Handle,
        memory: Handle,
        bitmap: Handle,
        old: Handle,
        bits: *mut u8,
        monitor: Monitor,
        width: u32,
        height: u32,
    }
    impl Capturer {
        pub fn new(
            index: usize,
            scale: f64,
            resolution: Option<(u32, u32)>,
        ) -> Result<Self, String> {
            let monitors = monitors()?;
            let monitor = *monitors
                .get(index.saturating_sub(1))
                .ok_or("Display index is unavailable")?;
            if monitor.width > 32768
                || monitor.height > 32768
                || (monitor.width as u64 * monitor.height as u64) > 32_000_000
            {
                return Err("Display exceeds the 32 megapixel capture limit".into());
            }
            let scale = capture_scale(monitor.width, monitor.height, scale, resolution);
            let width = ((monitor.width as f64 * scale).round() as u32).max(1);
            let height = ((monitor.height as f64 * scale).round() as u32).max(1);
            if width as u64 * height as u64 > MAX_CAPTURE_PIXELS {
                return Err("Desktop stream exceeds 8 megapixels; reduce capture scale".into());
            }
            let mut c = Self {
                screen: null_mut(),
                memory: null_mut(),
                bitmap: null_mut(),
                old: null_mut(),
                bits: null_mut(),
                monitor,
                width,
                height,
            };
            unsafe {
                c.screen = GetDC(null_mut());
                if c.screen.is_null() {
                    return Err(winerror("GetDC"));
                }
                c.memory = CreateCompatibleDC(c.screen);
                if c.memory.is_null() {
                    return Err(winerror("CreateCompatibleDC"));
                }
                let info = BitmapInfo {
                    size: 40,
                    width: width as i32,
                    height: -(height as i32),
                    planes: 1,
                    bits: 32,
                    compression: 0,
                    image_size: 0,
                    xppm: 0,
                    yppm: 0,
                    used: 0,
                    important: 0,
                    colors: [0],
                };
                let mut bits = null_mut();
                c.bitmap = CreateDIBSection(c.screen, &info, 0, &mut bits, null_mut(), 0);
                c.bits = bits.cast();
                if c.bitmap.is_null() || c.bits.is_null() {
                    return Err(winerror("CreateDIBSection"));
                }
                c.old = SelectObject(c.memory, c.bitmap);
                if c.old.is_null() || c.old as isize == -1 {
                    return Err(winerror("SelectObject"));
                }
            }
            if width != monitor.width || height != monitor.height {
                unsafe {
                    SetStretchBltMode(c.memory, 3);
                }
            }
            Ok(c)
        }
        pub fn frame(&mut self) -> Result<(&[u8], u32, u32), String> {
            let m = self.monitor;
            let ok = unsafe {
                if self.width == m.width && self.height == m.height {
                    BitBlt(
                        self.memory,
                        0,
                        0,
                        self.width as i32,
                        self.height as i32,
                        self.screen,
                        m.left,
                        m.top,
                        0x00CC0020 | 0x40000000,
                    )
                } else {
                    StretchBlt(
                        self.memory,
                        0,
                        0,
                        self.width as i32,
                        self.height as i32,
                        self.screen,
                        m.left,
                        m.top,
                        m.width as i32,
                        m.height as i32,
                        0x00CC0020 | 0x40000000,
                    )
                }
            };
            if ok == 0 {
                return Err(winerror(
                    "Desktop capture (the desktop may be locked or inaccessible)",
                ));
            }
            if unsafe { GdiFlush() } == 0 {
                return Err(winerror("GdiFlush"));
            }
            let raw = unsafe {
                std::slice::from_raw_parts(
                    self.bits,
                    self.width as usize * self.height as usize * 4,
                )
            };
            Ok((raw, self.width, self.height))
        }
    }

    impl Drop for Capturer {
        fn drop(&mut self) {
            unsafe {
                if !self.memory.is_null() && !self.old.is_null() && self.old as isize != -1 {
                    SelectObject(self.memory, self.old);
                }
                if !self.bitmap.is_null() {
                    DeleteObject(self.bitmap);
                }
                if !self.memory.is_null() {
                    DeleteDC(self.memory);
                }
                if !self.screen.is_null() {
                    ReleaseDC(null_mut(), self.screen);
                }
            }
        }
    }
    fn input(i: Input) -> Result<(), String> {
        if unsafe { SendInput(1, &i, size_of::<Input>() as i32) } != 1 {
            Err(winerror(
                "SendInput (cannot control a process with higher integrity)",
            ))
        } else {
            Ok(())
        }
    }
    fn mouse(flags: u32, data: u32) -> Result<(), String> {
        input(Input {
            kind: 0,
            data: InputData {
                mouse: MouseInput {
                    x: 0,
                    y: 0,
                    data,
                    flags,
                    time: 0,
                    extra: 0,
                },
            },
        })
    }
    fn touch(x: i32, y: i32, flags: u32) -> Result<(), String> {
        static INIT: OnceLock<bool> = OnceLock::new();
        if !*INIT.get_or_init(|| unsafe { InitializeTouchInjection(10, 2) != 0 }) {
            return Err("Windows touch injection initialization failed".into());
        }
        let mut contact: TouchInfo = unsafe { zeroed() };
        contact.pointer.kind = 2;
        contact.pointer.id = 1;
        contact.pointer.flags = flags;
        contact.pointer.pixel = Point { x, y };
        contact.mask = 7;
        contact.contact = WinRect {
            left: x - 2,
            top: y - 2,
            right: x + 2,
            bottom: y + 2,
        };
        contact.orientation = 90;
        contact.pressure = 512;
        if unsafe { InjectTouchInput(1, &contact) } == 0 {
            Err(winerror("InjectTouchInput"))
        } else {
            Ok(())
        }
    }
    fn release_touch(active: &mut Option<Point>) -> Result<(), String> {
        if let Some(point) = *active {
            // InjectTouchInput requires UP at the last injected location;
            // browser mouseup can arrive at a new position without mousemove.
            touch(point.x, point.y, 0x40000)?;
            *active = None;
        }
        Ok(())
    }
    static INPUT: Mutex<Option<Point>> = Mutex::new(None);
    pub fn action(v: &Value) -> Result<(), String> {
        let mut touch_active = INPUT.lock().map_err(|_| "Input lock poisoned")?;
        let action = v["action"].as_str().ok_or("Missing input action")?;
        if action == "key" || action == "text" {
            let text = v[if action == "text" { "text" } else { "key" }]
                .as_str()
                .ok_or("Missing keyboard text")?;
            let mut codes = Vec::new();
            let modifiers = [
                ("ctrlKey", 0x11),
                ("altKey", 0x12),
                ("shiftKey", 0x10),
                ("metaKey", 0x5B),
            ];
            let shortcut = action == "key"
                && modifiers
                    .iter()
                    .any(|(name, _)| v[*name].as_bool() == Some(true));
            if shortcut {
                for (name, vk) in modifiers {
                    if v[name].as_bool() == Some(true) {
                        codes.push(virtual_key(vk, false));
                    }
                }
            }
            if action == "key"
                && let Some(vk) = named_key(text)
            {
                codes.extend([virtual_key(vk, false), virtual_key(vk, true)]);
            } else if shortcut && text.len() == 1 && text.as_bytes()[0].is_ascii_alphanumeric() {
                let vk = text.as_bytes()[0].to_ascii_uppercase() as u16;
                codes.extend([virtual_key(vk, false), virtual_key(vk, true)]);
            } else {
                codes.extend(unicode_keys(text));
            }
            if shortcut {
                for (name, vk) in modifiers.into_iter().rev() {
                    if v[name].as_bool() == Some(true) {
                        codes.push(virtual_key(vk, true));
                    }
                }
            }
            let inputs: Vec<Input> = codes
                .into_iter()
                .map(|(vk, scan, flags)| Input {
                    kind: 1,
                    data: InputData {
                        key: KeyboardInput {
                            vk,
                            scan,
                            flags,
                            time: 0,
                            extra: 0,
                        },
                    },
                })
                .collect();
            if unsafe {
                SendInput(
                    inputs.len() as u32,
                    inputs.as_ptr(),
                    size_of::<Input>() as i32,
                )
            } != inputs.len() as u32
            {
                return Err(winerror(
                    "SendInput keyboard (target may have higher integrity)",
                ));
            }
            return Ok(());
        }
        if action == "scroll" {
            let delta = v
                .get("delta")
                .and_then(number)
                .unwrap_or(0.)
                .clamp(-12000., 12000.) as i32;
            return mouse(0x800, delta as u32);
        }
        let (down, up) = match v["button"].as_str().unwrap_or("left") {
            "left" => (2, 4),
            "right" => (8, 16),
            "middle" => (32, 64),
            _ => return Err("Unsupported mouse button".into()),
        };
        let touch_pointer = v["type"].as_str() == Some("touch") && down == 2;
        if action == "mouseup" && v.get("x_percent").is_none() && v.get("y_percent").is_none() {
            return if touch_pointer {
                release_touch(&mut touch_active)
            } else {
                mouse(up, 0)
            };
        }
        let index = v["monitor"].as_u64().unwrap_or(1) as usize;
        let list = monitors()?;
        let m = list
            .get(index.saturating_sub(1))
            .ok_or("Display index unavailable")?;
        let coordinate = |name: &str| {
            v.get(name)
                .and_then(number)
                .filter(|n| n.is_finite())
                .unwrap_or(0.5)
                .clamp(0., 1.)
        };
        let x =
            m.left + (coordinate("x_percent") * (m.width.saturating_sub(1)) as f64).round() as i32;
        let y =
            m.top + (coordinate("y_percent") * (m.height.saturating_sub(1)) as f64).round() as i32;
        // A long press in the mobile client explicitly requests the right
        // button. Native touch contacts only generate primary clicks.
        if touch_pointer {
            return match action {
                "mousedown" => {
                    release_touch(&mut touch_active)?;
                    touch(x, y, 0x10000 | 2 | 4)?;
                    *touch_active = Some(Point { x, y });
                    Ok(())
                }
                "mousemove" if touch_active.is_some() => {
                    touch(x, y, 0x20000 | 2 | 4)?;
                    *touch_active = Some(Point { x, y });
                    Ok(())
                }
                "mousemove" => {
                    if unsafe { SetCursorPos(x, y) } != 0 {
                        Ok(())
                    } else {
                        Err(winerror("SetCursorPos"))
                    }
                }
                "mouseup" => release_touch(&mut touch_active),
                "click" => {
                    release_touch(&mut touch_active)?;
                    touch(x, y, 0x10000 | 2 | 4)?;
                    *touch_active = Some(Point { x, y });
                    std::thread::sleep(Duration::from_millis(20));
                    release_touch(&mut touch_active)
                }
                _ => Err("Unknown pointer action".into()),
            };
        }
        if !matches!(action, "mousemove" | "mousedown" | "mouseup" | "click") {
            return Err("Unknown input action".into());
        }
        if unsafe { SetCursorPos(x, y) } == 0 {
            return Err(winerror("SetCursorPos"));
        }
        match action {
            "mousedown" => mouse(down, 0),
            "mouseup" => mouse(up, 0),
            "click" => {
                mouse(down, 0)?;
                mouse(up, 0)
            }
            _ => Ok(()),
        }
    }
    static CLIPBOARD: Mutex<()> = Mutex::new(());
    struct Clipboard {
        owner: Handle,
    }
    impl Clipboard {
        fn open() -> Result<Self, String> {
            // A real HWND is required: OpenClipboard(NULL) followed by
            // EmptyClipboard sets a null owner and makes SetClipboardData fail.
            let class: Vec<u16> = "STATIC".encode_utf16().chain(Some(0)).collect();
            let owner = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    null(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    -3isize as Handle,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            if owner.is_null() {
                return Err(winerror("CreateWindowExW clipboard owner"));
            }
            for _ in 0..10 {
                if unsafe { OpenClipboard(owner) } != 0 {
                    return Ok(Self { owner });
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            unsafe {
                DestroyWindow(owner);
            }
            Err(winerror("OpenClipboard"))
        }
    }
    impl Drop for Clipboard {
        fn drop(&mut self) {
            unsafe {
                CloseClipboard();
                DestroyWindow(self.owner);
            }
        }
    }
    pub fn clipboard_get() -> Result<String, String> {
        let _guard = CLIPBOARD.lock().map_err(|_| "Clipboard lock poisoned")?;
        let _clipboard = Clipboard::open()?;
        unsafe {
            let h = GetClipboardData(13);
            if h.is_null() {
                return Ok(String::new());
            }
            // A 4 MiB ASCII clipboard uses 4 Mi UTF-16 code units plus NUL.
            // Reject an oversized clipboard instead of silently truncating it.
            let len = (GlobalSize(h) / 2).min(MAX_CLIPBOARD_BYTES + 1);
            let p = GlobalLock(h) as *const u16;
            if p.is_null() {
                return Err(winerror("GlobalLock"));
            }
            let slice = std::slice::from_raw_parts(p, len);
            let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
            let text =
                (end <= MAX_CLIPBOARD_BYTES).then(|| String::from_utf16_lossy(&slice[..end]));
            GlobalUnlock(h);
            text.filter(|s| s.len() <= MAX_CLIPBOARD_BYTES)
                .ok_or_else(|| "Clipboard exceeds 4 MiB.".into())
        }
    }
    pub fn clipboard_set(text: &str) -> Result<(), String> {
        let _guard = CLIPBOARD.lock().map_err(|_| "Clipboard lock poisoned")?;
        let _clipboard = Clipboard::open()?;
        let text: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let h = GlobalAlloc(2, text.len() * 2);
            if h.is_null() {
                return Err(winerror("GlobalAlloc"));
            }
            let p = GlobalLock(h);
            if p.is_null() {
                GlobalFree(h);
                return Err(winerror("GlobalLock"));
            }
            std::ptr::copy_nonoverlapping(text.as_ptr(), p as *mut u16, text.len());
            GlobalUnlock(h);
            if EmptyClipboard() == 0 {
                GlobalFree(h);
                return Err(winerror("EmptyClipboard"));
            }
            if SetClipboardData(13, h).is_null() {
                GlobalFree(h);
                return Err(winerror("SetClipboardData"));
            }
            Ok(())
        }
    }
    #[repr(C, packed)]
    struct WaveFormat {
        format: u16,
        channels: u16,
        rate: u32,
        bytes_per_sec: u32,
        align: u16,
        bits: u16,
        extra: u16,
    }
    #[repr(C)]
    struct WaveHeader {
        data: *mut u8,
        len: u32,
        recorded: u32,
        user: usize,
        flags: u32,
        loops: u32,
        next: *mut WaveHeader,
        reserved: usize,
    }
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn waveInOpen(
            device: *mut Handle,
            id: u32,
            format: *const WaveFormat,
            callback: usize,
            instance: usize,
            flags: u32,
        ) -> u32;
        fn waveInPrepareHeader(device: Handle, header: *mut WaveHeader, size: u32) -> u32;
        fn waveInUnprepareHeader(device: Handle, header: *mut WaveHeader, size: u32) -> u32;
        fn waveInAddBuffer(device: Handle, header: *mut WaveHeader, size: u32) -> u32;
        fn waveInStart(device: Handle) -> u32;
        fn waveInReset(device: Handle) -> u32;
        fn waveInClose(device: Handle) -> u32;
    }
    struct Audio {
        device: Handle,
        // WinMM retains each header pointer while the queue is being filled.
        #[allow(clippy::vec_box)]
        headers: Vec<Box<WaveHeader>>,
        _buffers: Vec<Vec<u8>>,
    }
    impl Audio {
        fn new() -> Result<Self, String> {
            let format = WaveFormat {
                format: 1,
                channels: 2,
                rate: 44100,
                bytes_per_sec: 44100 * 4,
                align: 4,
                bits: 16,
                extra: 0,
            };
            let mut device = null_mut();
            let code = unsafe { waveInOpen(&mut device, u32::MAX, &format, 0, 0, 0) };
            if code != 0 {
                return Err(format!(
                    "Default microphone cannot record 44100 Hz stereo PCM (waveInOpen error {code})"
                ));
            }
            let mut audio = Self {
                device,
                headers: Vec::with_capacity(4),
                _buffers: Vec::with_capacity(4),
            };
            for _ in 0..4 {
                let mut buffer = vec![0u8; 8192];
                let header = Box::new(WaveHeader {
                    data: buffer.as_mut_ptr(),
                    len: buffer.len() as u32,
                    recorded: 0,
                    user: 0,
                    flags: 0,
                    loops: 0,
                    next: null_mut(),
                    reserved: 0,
                });
                audio._buffers.push(buffer);
                audio.headers.push(header);
                let header = audio.headers.last_mut().unwrap().as_mut();
                let code =
                    unsafe { waveInPrepareHeader(device, header, size_of::<WaveHeader>() as u32) };
                if code != 0 {
                    return Err(format!("waveInPrepareHeader error {code}"));
                }
                let code =
                    unsafe { waveInAddBuffer(device, header, size_of::<WaveHeader>() as u32) };
                if code != 0 {
                    return Err(format!("waveInAddBuffer error {code}"));
                }
            }
            let code = unsafe { waveInStart(device) };
            if code != 0 {
                return Err(format!("waveInStart error {code}"));
            }
            Ok(audio)
        }
    }
    impl Drop for Audio {
        fn drop(&mut self) {
            unsafe {
                waveInReset(self.device);
                for header in &mut self.headers {
                    waveInUnprepareHeader(
                        self.device,
                        header.as_mut(),
                        size_of::<WaveHeader>() as u32,
                    );
                }
                waveInClose(self.device);
            }
        }
    }
    pub fn audio(
        tx: mpsc::Sender<Result<Vec<u8>, std::io::Error>>,
        ready: tokio::sync::oneshot::Sender<Result<(), String>>,
    ) {
        let mut audio = match Audio::new() {
            Ok(audio) => {
                let _ = ready.send(Ok(()));
                audio
            }
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        while !STOPPING.load(Ordering::Acquire) && !tx.is_closed() {
            let mut read = false;
            for header in &mut audio.headers {
                let flags = unsafe { std::ptr::read_volatile(std::ptr::addr_of!(header.flags)) };
                if flags & 1 == 0 {
                    continue;
                }
                read = true;
                let n = header.recorded.min(header.len) as usize;
                if n > 0 {
                    let bytes = unsafe { std::slice::from_raw_parts(header.data, n) }.to_vec();
                    if blocking_send(&tx, Ok(bytes)).is_err() {
                        return;
                    }
                }
                header.recorded = 0;
                let code = unsafe {
                    waveInAddBuffer(
                        audio.device,
                        header.as_mut(),
                        size_of::<WaveHeader>() as u32,
                    )
                };
                if code != 0 {
                    let _ = blocking_send(
                        &tx,
                        Err(std::io::Error::other(format!(
                            "waveInAddBuffer error {code}"
                        ))),
                    );
                    return;
                }
            }
            if !read {
                std::thread::sleep(Duration::from_millis(5))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SettingsRoot(std::path::PathBuf);
    impl SettingsRoot {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("winmng-rdp-settings-{}", crate::random_id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn state(&self) -> AppState {
            let root = &self.0;
            AppState {
                root: root.clone(),
                secure_cookies: false,
                auth: Arc::new(crate::auth::AuthState::new(root).unwrap()),
                #[cfg(winmng_feature = "files")]
                files: Arc::new(crate::files::FilesState::new(root)),
                #[cfg(winmng_feature = "modules")]
                modules: Arc::new(crate::modules::ModulesState::new(root)),
                #[cfg(winmng_feature = "dashboard")]
                system: Arc::new(crate::system::SystemState::new(root)),
                #[cfg(winmng_feature = "shell")]
                shell: Arc::new(crate::shell::ShellState::new(root)),
                remote: Arc::new(RemoteState::new(root)),
                templates: Arc::new(crate::templates().unwrap()),
            }
        }
    }
    impl Drop for SettingsRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn simulated_audio(
        lease: crate::auth::SessionLease,
        idle: Duration,
    ) -> (mpsc::Sender<Bytes>, Arc<Semaphore>, Response) {
        let slots = Arc::new(Semaphore::new(1));
        let permit = slots.clone().try_acquire_owned().unwrap();
        let (tx, rx) = mpsc::channel::<Bytes>(1);
        let stream = futures_util::stream::unfold((rx, permit), |(mut rx, permit)| async move {
            let data = rx.recv().await?;
            Some((Ok::<_, std::io::Error>(data), (rx, permit)))
        });
        let response = ([("Cache-Control", "no-store")], Body::from_stream(stream)).into_response();
        (tx, slots, session_audio(response, lease, idle))
    }

    #[tokio::test]
    async fn audio_revocation_stops_a_blocked_writer_and_discards_buffered_pcm() {
        let (alive, lease) = crate::auth::SessionLease::test_pair(Duration::from_secs(60));
        let (tx, slots, response) = simulated_audio(lease, Duration::from_secs(10));
        assert_eq!(response.headers()["cache-control"], "no-store");
        let mut body = response.into_body().into_data_stream();
        let pcm = Bytes::from_static(&[42; 8192]);
        tx.send(pcm.clone()).await.unwrap();
        assert_eq!(body.next().await.unwrap().unwrap(), pcm);
        tx.send(pcm.clone()).await.unwrap();
        tx.send(pcm).await.unwrap();
        drop(tx.reserve().await.unwrap()); // One queued, one blocked on the HTTP writer.
        assert_eq!(slots.available_permits(), 0);
        drop(alive);
        tokio::time::timeout(Duration::from_secs(1), tx.closed())
            .await
            .unwrap();
        assert_eq!(slots.available_permits(), 1);
        assert!(body.next().await.is_none());
    }

    #[tokio::test]
    async fn audio_releases_the_source_on_expiry_client_drop_or_either_stall() {
        let short = Duration::from_millis(40);
        let long = Duration::from_secs(60);
        for (ttl, idle, blocked, disconnect) in [
            (short, long, false, false),
            (long, long, false, true),
            (long, short, false, false),
            (long, short, true, false),
        ] {
            let (_alive, lease) = crate::auth::SessionLease::test_pair(ttl);
            let (tx, slots, response) = simulated_audio(lease, idle);
            if blocked {
                for _ in 0..2 {
                    tx.send(Bytes::from_static(b"pcm")).await.unwrap();
                }
            }
            if disconnect {
                drop(response);
            }
            tokio::time::timeout(Duration::from_secs(1), tx.closed())
                .await
                .unwrap();
            assert_eq!(slots.available_permits(), 1);
        }
    }

    #[tokio::test]
    async fn audio_rejects_invalid_sessions_and_revoked_initialization_before_capture() {
        let root = SettingsRoot::new();
        let state = root.state();
        let (alive, lease) = crate::auth::SessionLease::test_pair(Duration::from_secs(60));
        drop(alive);
        for (sid, expected) in [
            ("0", StatusCode::BAD_REQUEST),
            ("null", StatusCode::UNAUTHORIZED),
        ] {
            let result = audio(
                State(state.clone()),
                axum::Extension(lease.clone()),
                HeaderMap::new(),
                Query(HashMap::from([("session_id".into(), sid.into())])),
            )
            .await;
            assert_eq!(result.unwrap_err().0, expected);
            assert_eq!(state.remote.audio_streams.available_permits(), 2);
        }
    }

    #[tokio::test]
    async fn remote_permissions_and_turbo_survive_partial_updates() {
        let root = SettingsRoot::new();
        let state = root.state();
        let error = clipboard_set(
            State(state.clone()),
            HeaderMap::new(),
            Json(serde_json::from_value(json!({"allow_input":true,"text":"test"})).unwrap()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.0, StatusCode::FORBIDDEN);
        let error = update_rdp_settings(State(state.clone()), Json(json!({"allow_power":true})))
            .await
            .unwrap_err();
        assert_eq!(error.0, StatusCode::FORBIDDEN);
        let _ = update_rdp_settings(
            State(state.clone()),
            Json(json!({"allow_input":true,"turbo_mode":true})),
        )
        .await
        .unwrap();
        let _ = update_rdp_settings(State(state.clone()), Json(json!({"quality":45})))
            .await
            .unwrap();
        let cfg = config::load(&root.0).unwrap().remote_desktop;
        assert!(cfg.turbo_mode && cfg.allow_input && !cfg.allow_power);
        let request = serde_json::from_value(
            json!({"action":"invalid", "confirm":"invalid", "session_id":null}),
        )
        .unwrap();
        assert_eq!(
            remote_power::power(State(state.clone()), Json(request))
                .await
                .unwrap_err()
                .0,
            StatusCode::FORBIDDEN
        );
        config::update(&root.0, |persisted| {
            persisted.remote_desktop.allow_power = true;
            Ok(())
        })
        .unwrap();
        let updated = update_rdp_settings(State(state), Json(json!({"turbo_mode":false})))
            .await
            .unwrap();
        assert_eq!(updated.0["allow_power"], false);
        let persisted = config::load(&root.0).unwrap().remote_desktop;
        assert!(!persisted.turbo_mode && persisted.allow_power);
    }

    #[test]
    fn clipboard_limits_and_explicit_local_target_are_preserved() {
        let mut cfg = CaptureConfig::default();
        cfg.update(&json!({"source":"display", "monitor":3, "session_id":42}));
        let unchanged: ClipboardWrite = serde_json::from_str(r#"{"text":"test"}"#).unwrap();
        unchanged.apply_target(&mut cfg).unwrap();
        assert_eq!(cfg.session_id, Some(42));
        assert_eq!(cfg.source.as_deref(), Some("display"));
        let local: ClipboardWrite =
            serde_json::from_str(r#"{"text":"","monitor":1,"session_id":null,"source":null}"#)
                .unwrap();
        local.apply_target(&mut cfg).unwrap();
        assert!(cfg.session_id.is_none() && cfg.source.is_none());
        assert_eq!(cfg.monitor, 1);
        assert_eq!(
            clipboard_text("abc\0def".into()).unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
        let mut value = "🦀".repeat(MAX_CLIPBOARD_BYTES / 4);
        value = clipboard_text(value).unwrap();
        value.push('!');
        assert_eq!(
            clipboard_text(value).unwrap_err().0,
            StatusCode::PAYLOAD_TOO_LARGE
        );
    }

    #[tokio::test]
    async fn settings_handlers_round_trip_saved_codec_preferences_and_preserve_partial_updates() {
        let root = SettingsRoot::new();
        std::fs::write(root.0.join("config.json"), br#"{"port":1234,"operator_extension":{"keep":true},"remote_desktop":{"extension":42}}"#).unwrap();
        let state = root.state();
        assert_eq!(
            rdp_settings(State(state.clone())).await.unwrap().0,
            serde_json::to_value(config::RemoteDesktopConfig::default()).unwrap()
        );
        // Simulate --allow-remote-input: effective runtime permission must not
        // be lost when the request only edits stream preferences.
        state.remote.desktop_config.lock().unwrap().allow_input = true;
        assert!(!config::load(&root.0).unwrap().remote_desktop.allow_input);
        let mut response = update_rdp_settings(
            State(state.clone()),
            Json(json!({
                "codec":"h264", "encoder":"libx264", "preset":"low-latency", "fast_mode":true,
                "fps":120, "quality":85, "scale":0.5
            })),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(
            response.as_object_mut().unwrap().remove("status"),
            Some(json!("ok"))
        );
        let expected = config::RemoteDesktopConfig {
            codec: "h264".into(),
            encoder: "libx264".into(),
            preset: "low-latency".into(),
            fast_mode: true,
            fps: 120,
            quality: 85,
            scale: 0.5,
            allow_input: true,
            ..Default::default()
        };
        assert_eq!(response, serde_json::to_value(&expected).unwrap());
        assert_eq!(
            rdp_settings(State(state.clone())).await.unwrap().0,
            response
        );
        assert_eq!(config::load(&root.0).unwrap().remote_desktop, expected);
        let mut reloaded_state = state.clone();
        reloaded_state.remote = Arc::new(RemoteState::new(&root.0));
        assert_eq!(
            rdp_settings(State(reloaded_state.clone())).await.unwrap().0,
            response
        );
        let capture = capture_config(&reloaded_state.remote);
        assert_eq!(
            (
                capture.codec.as_str(),
                capture.encoder.as_str(),
                capture.preset.as_str()
            ),
            ("h264", "libx264", "low-latency")
        );
        assert!(capture.fast_mode);
        assert!(
            capture.h264.is_none(),
            "loading a preference is not a wire negotiation"
        );

        // Another settings API can write between these two requests. Only the
        // remote desktop section belongs to this API's read/modify/write.
        config::update(&root.0, |config| {
            config.port = 4321;
            config.terminal_home = Some("~".into());
            Ok(())
        })
        .unwrap();
        let mut partial = update_rdp_settings(State(state.clone()), Json(json!({"fps":61})))
            .await
            .unwrap()
            .0;
        partial.as_object_mut().unwrap().remove("status");
        let expected = config::RemoteDesktopConfig {
            fps: 61,
            ..expected
        };
        assert_eq!(partial, serde_json::to_value(&expected).unwrap());
        assert_eq!(rdp_settings(State(state.clone())).await.unwrap().0, partial);
        let reloaded = config::load(&root.0).unwrap();
        assert_eq!(reloaded.remote_desktop, expected);
        assert_eq!(reloaded.port, 4321);
        assert_eq!(reloaded.terminal_home.as_deref(), Some("~"));
        let document: Value =
            serde_json::from_slice(&std::fs::read(root.0.join("config.json")).unwrap()).unwrap();
        assert_eq!(document["operator_extension"]["keep"], true);
        assert_eq!(document["remote_desktop"]["extension"], 42);
        let revoked = update_rdp_settings(
            State(state),
            Json(json!({"allow_input":false,"fast_mode":false})),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(revoked["allow_input"], false);
        assert_eq!(revoked["fast_mode"], false);
        assert!(!config::load(&root.0).unwrap().remote_desktop.allow_input);
    }

    #[tokio::test]
    async fn settings_reject_invalid_enums_and_types_without_persisting_partial_changes() {
        let root = SettingsRoot::new();
        let state = root.state();
        let saved = update_rdp_settings(
            State(state.clone()),
            Json(json!({
                "codec":"h264", "encoder":"h264_nvenc", "preset":"p4", "fast_mode":true,
                "allow_input":true
            })),
        )
        .await
        .unwrap();
        assert_eq!(saved.0["status"], "ok");
        let before = std::fs::read(root.0.join("config.json")).unwrap();
        let settings = rdp_settings(State(state.clone())).await.unwrap().0;
        for mut patch in [
            json!({"codec":"raw"}),
            json!({"codec":"h265"}),
            json!({"codec":""}),
            json!({"codec":null}),
            json!({"codec":1}),
            json!({"encoder":"builtin"}),
            json!({"encoder":"libx264 -threads 99"}),
            json!({"encoder":"/tmp/encoder"}),
            json!({"encoder":[]}),
            json!({"preset":"p8"}),
            json!({"preset":"unknown"}),
            json!({"preset":"x".repeat(32 * 1024)}),
            json!({"preset":false}),
            json!({"fast_mode":"true"}),
            json!({"fast_mode":null}),
            json!({"fast_mode":1}),
            json!({"turbo_mode":"false"}),
            json!({"allow_input":"false"}),
            json!(null),
            json!([]),
            json!("not an object"),
        ] {
            if let Some(object) = patch.as_object_mut() {
                object.insert("fps".into(), json!(45));
            }
            let error = update_rdp_settings(State(state.clone()), Json(patch))
                .await
                .unwrap_err();
            assert_eq!(error.0, StatusCode::BAD_REQUEST);
            assert_eq!(std::fs::read(root.0.join("config.json")).unwrap(), before);
            assert_eq!(
                rdp_settings(State(state.clone())).await.unwrap().0,
                settings
            );
        }
    }

    #[test]
    fn saved_video_preferences_still_require_explicit_negotiation_for_each_stream() {
        let state = RemoteState::with_config(config::RemoteDesktopConfig {
            codec: "h264".into(),
            encoder: "h264_qsv".into(),
            preset: "medium".into(),
            fast_mode: true,
            ..Default::default()
        });
        let mut capture = capture_config(&state);
        assert_eq!(
            (
                capture.codec.as_str(),
                capture.encoder.as_str(),
                capture.preset.as_str()
            ),
            ("h264", "h264_qsv", "medium")
        );
        assert!(capture.fast_mode);
        for patch in [
            json!({}),
            json!({"fps":60}),
            json!({"codec":"h264"}),
            json!({"codec":"h264","video_protocol":2}),
            json!({"video_protocol":1}),
        ] {
            capture.update(&patch);
            assert!(capture.h264.is_none());
            assert_eq!(capture.json()["codec"], "jpeg");
            assert_eq!(capture.json()["encoder"], "builtin");
            assert!(capture.json().get("video_protocol").is_none());
        }
        assert!(
            !capture.allow_input,
            "saving Fast mode must not enable desktop input"
        );
        capture.update(&json!({"codec":"h264","video_protocol":1}));
        assert_eq!(capture.h264, Some(remote_h264::EncoderChoice::Qsv));
        assert_eq!(capture.json()["encoder"], "h264_qsv");
        assert_eq!(capture.json()["preset"], "medium");
        let mut forwarded = CaptureConfig::default();
        forwarded.update(&capture.json());
        assert_eq!(forwarded.encoder_identity(), capture.encoder_identity());
        assert!(capture_config(&state).h264.is_none());
        capture.update(&json!({"codec":"jpeg"}));
        assert!(capture.h264.is_none());
    }

    #[test]
    fn persisted_encoder_and_preset_allowlists_match_runtime_support() {
        let mut settings = config::RemoteDesktopConfig::default();
        for codec in config::REMOTE_CODECS {
            settings.codec = (*codec).into();
            settings.validate().unwrap();
        }
        for encoder in config::REMOTE_ENCODERS {
            assert!(
                remote_h264::EncoderChoice::parse(encoder).is_some(),
                "{encoder}"
            );
            settings.encoder = (*encoder).into();
            settings.validate().unwrap();
        }
        for preset in config::REMOTE_PRESETS {
            assert!(
                remote_h264::normalize_preset(preset) != "auto" || *preset == "auto",
                "{preset}"
            );
            settings.preset = (*preset).into();
            settings.validate().unwrap();
        }
    }

    #[test]
    fn proxy_websocket_limits_initialize_without_panicking_and_fit_a_full_message() {
        use tokio_tungstenite::tungstenite::{WebSocket as ClientSocket, protocol::Role};

        for input_only in [false, true] {
            let config = proxy_websocket_config(input_only);
            let limit = if input_only {
                64 * 1024
            } else {
                MAX_JPEG_BYTES
            };
            assert_eq!(config.max_message_size, Some(limit));
            assert_eq!(config.max_frame_size, Some(limit));
            assert!(config.max_write_buffer_size > config.write_buffer_size);
            assert!(config.max_write_buffer_size >= config.write_buffer_size + limit + 14);
            for role in [Role::Client, Role::Server] {
                // Initialization executes Tungstenite's configuration assertions;
                // no desktop, agent process, or network access is required.
                let socket = ClientSocket::from_raw_socket(
                    std::io::Cursor::new(Vec::<u8>::new()),
                    role,
                    Some(config),
                );
                assert_eq!(
                    socket.get_config().max_write_buffer_size,
                    config.max_write_buffer_size
                );
            }
        }
    }
    #[test]
    fn preset_only_updates_restart_video_but_not_equivalent_encoder_settings() {
        for encoder in ["cpu", "h264_nvenc", "h264_qsv", "h264_amf", "gpu"] {
            let mut cfg = CaptureConfig::default();
            cfg.update(
                &json!({"codec":"h264","video_protocol":1,"encoder":encoder,"preset":"ultrafast"}),
            );
            let fast = cfg.encoder_identity();
            cfg.update(&json!({"preset":"low-latency"}));
            assert_eq!(
                cfg.encoder_identity(),
                fast,
                "equivalent preset for {encoder}"
            );
            cfg.update(&json!({"preset":"medium"}));
            assert_ne!(
                cfg.encoder_identity(),
                fast,
                "preset-only change for {encoder}"
            );
            assert_eq!(cfg.encoder_identity().h264, fast.h264);
            assert_eq!(cfg.encoder_identity().fps, fast.fps);
            assert_eq!(cfg.encoder_identity().quality, fast.quality);
            cfg.update(&json!({"fast_mode":true}));
            let forced_fast = cfg.encoder_identity();
            assert_eq!(
                (forced_fast.fps, forced_fast.quality),
                (config::MAX_REMOTE_FPS, 30)
            );
            assert_eq!(forced_fast.preset, fast.preset);
            cfg.update(&json!({"preset":"slow"}));
            assert_eq!(
                cfg.encoder_identity(),
                forced_fast,
                "Fast mode overrides the saved preset"
            );
            cfg.update(&json!({"fast_mode":false}));
            assert_ne!(cfg.encoder_identity(), forced_fast);
        }
        let mut jpeg = CaptureConfig::default();
        let initial = jpeg.encoder_identity();
        jpeg.update(&json!({"preset":"slow"}));
        assert_eq!(jpeg.encoder_identity(), initial, "JPEG has no video preset");
    }
    #[test]
    fn fast_mode_uses_the_fps_cap_without_overwriting_saved_encoding_preferences() {
        let mut cfg = CaptureConfig::default();
        cfg.update(&json!({
            "codec":"h264","video_protocol":1,"encoder":"cpu",
            "fps":37,"quality":91,"preset":"medium"
        }));
        assert_eq!(cfg.encoding_settings(), (37, 91, "medium"));
        cfg.update(&json!({"fast_mode":true}));
        let fast = cfg.encoder_identity();
        assert_eq!(
            cfg.encoding_settings(),
            (config::MAX_REMOTE_FPS, 30, "ultrafast")
        );
        assert_eq!(
            (cfg.fps, cfg.quality, cfg.preset.as_str()),
            (37, 91, "medium")
        );
        let mut forwarded = CaptureConfig::default();
        forwarded.update(&cfg.json());
        assert_eq!(forwarded.encoder_identity(), fast);
        assert_eq!((forwarded.fps, forwarded.quality), (37, 91));
        assert!(!forwarded.allow_input);

        cfg.update(&json!({"fps":0,"quality":95,"preset":"slow"}));
        assert_eq!(cfg.encoder_identity(), fast);
        cfg.update(&json!({"fast_mode":false}));
        assert_eq!(cfg.encoding_settings(), (1, 95, "slow"));
        assert!(!cfg.allow_input);

        for requested in [-1., 0., 1., 59.9, config::MAX_REMOTE_FPS as f64 + 1., 1e15] {
            cfg.update(&json!({"fps":requested}));
            let bounded = requested.clamp(1., config::MAX_REMOTE_FPS as f64) as u32;
            assert_eq!(cfg.encoding_settings().0, bounded);
            cfg.update(&json!({"fast_mode":true}));
            assert_eq!(cfg.encoding_settings().0, config::MAX_REMOTE_FPS);
            assert_eq!(cfg.fps, bounded);
            cfg.update(&json!({"fast_mode":false}));
            assert_eq!(cfg.encoding_settings().0, bounded);
        }
        let fps = cfg.fps;
        for invalid in ["NaN", "inf", "-inf", "not-a-number"] {
            cfg.update(&json!({"fps":invalid}));
            assert_eq!(cfg.fps, fps);
        }
    }
    #[test]
    fn unknown_preset_preferences_are_bounded_and_safe_when_forwarded_to_agents() {
        let mut cfg = CaptureConfig::default();
        cfg.update(&json!({"codec":"h264","video_protocol":1,"encoder":"cpu","preset":"x".repeat(32 * 1024)}));
        assert_eq!(cfg.preset, "auto");
        assert_eq!(cfg.json()["preset"], "auto");
        let mut forwarded = CaptureConfig::default();
        forwarded.update(&cfg.json());
        assert_eq!(forwarded.encoder_identity(), cfg.encoder_identity());
    }
    #[test]
    fn detects_damage_and_ignores_unused_alpha() {
        let base = vec![0u8; 4 * 4 * 4];
        let mut now = base.clone();
        assert_eq!(damage_rect(&now, &base, 4, 4, false), None);
        now[(2 * 4 + 1) * 4] = 12;
        now[(3 * 4 + 2) * 4 + 2] = 24;
        assert_eq!(
            damage_rect(&now, &base, 4, 4, false),
            Some(Rect {
                x: 1,
                y: 2,
                width: 2,
                height: 2
            })
        );
        let mut alpha = base.clone();
        alpha[3] = 255;
        assert_eq!(damage_rect(&alpha, &base, 4, 4, false), None);
        assert_eq!(
            damage_rect(&base, &[], 4, 4, false),
            Some(Rect {
                x: 0,
                y: 0,
                width: 4,
                height: 4
            })
        );
    }
    #[test]
    fn whole_frame_damage_agrees_with_jpeg_rgb_detection_and_ignores_padding() {
        for (width, height) in [(1, 1), (3, 5), (17, 3)] {
            let base = [7, 11, 19, 0].repeat((width * height) as usize);
            let mut now = base.clone();
            let full = Rect {
                x: 0,
                y: 0,
                width,
                height,
            };
            for alpha in now.iter_mut().skip(3).step_by(4) {
                *alpha = 255;
            }
            assert_eq!(full_frame_damage(&now, &base, width, height, false), None);
            assert_eq!(damage_rect(&now, &base, width, height, false), None);
            for pixel in 0..width * height {
                for channel in 0..3 {
                    let at = pixel as usize * 4 + channel;
                    now[at] ^= 1;
                    assert_eq!(
                        full_frame_damage(&now, &base, width, height, false),
                        Some(full)
                    );
                    assert_eq!(
                        damage_rect(&now, &base, width, height, false),
                        Some(Rect {
                            x: pixel % width,
                            y: pixel / width,
                            width: 1,
                            height: 1,
                        })
                    );
                    now[at] ^= 1;
                }
            }
            assert_eq!(full_frame_damage(&now, &base, width, height, false), None);
            for previous in [base.as_slice(), &[], &base[..base.len() - 1]] {
                assert_eq!(
                    full_frame_damage(&now, previous, width, height, true),
                    Some(full),
                    "configuration/periodic refresh always sends a full frame"
                );
                assert_eq!(
                    full_frame_damage(&now, previous, width, height, false),
                    (previous.len() != now.len()).then_some(full)
                );
            }
        }
    }
    #[test]
    fn both_damage_scans_reject_invalid_frames_even_for_forced_refreshes() {
        let pixels = [0; 65];
        for (width, height, len) in [
            (0, 4, 64),
            (4, 0, 64),
            (4, 4, 63),
            (4, 4, 65),
            (2, 2, 15),
            (1, 1, 0),
            (1, 1, 5),
            (4096, 4096, 64),
            (u32::MAX, u32::MAX, 64),
        ] {
            for full in [false, true] {
                for previous in [&pixels[..], &pixels[..9], &[]] {
                    assert_eq!(
                        full_frame_damage(&pixels[..len], previous, width, height, full),
                        None
                    );
                    assert_eq!(
                        damage_rect(&pixels[..len], previous, width, height, full),
                        None
                    );
                }
            }
        }
    }
    #[test]
    fn jpeg_frame_matches_existing_browser_protocol() {
        let pixels = vec![125u8; 16 * 16 * 4];
        let out = encode_rect(
            &pixels,
            16,
            Rect {
                x: 2,
                y: 3,
                width: 4,
                height: 5,
            },
            70,
        )
        .unwrap();
        for (i, n) in [2i32, 3, 4, 5].iter().enumerate() {
            assert_eq!(&out[i * 4..i * 4 + 4], &n.to_le_bytes())
        }
        assert_eq!(&out[16..18], &[0xff, 0xd8]);
        assert_eq!(&out[out.len() - 2..], &[0xff, 0xd9]);
        let header = turbojpeg::read_header(&out[16..]).unwrap();
        assert_eq!((header.width, header.height), (4, 5));
    }
    #[test]
    fn turbojpeg_encodes_odd_offset_rows_to_the_bottom_right_edge() {
        let stride = 23;
        let rect = Rect {
            x: 6,
            y: 4,
            width: 17,
            height: 17,
        };
        let mut pixels = [0, 255, 0, 255].repeat(stride as usize * 21);
        for y in 0..rect.height {
            for x in 0..rect.width {
                let at = (((rect.y + y) * stride + rect.x + x) * 4) as usize;
                pixels[at..at + 4].copy_from_slice(&[
                    20 + y as u8 * 8,
                    40 + x as u8 * 6,
                    220,
                    (x + y) as u8,
                ]);
            }
        }
        let mut encoder = JpegEncoder::new().unwrap();
        let packet = encoder.encode_rect(&pixels, stride, rect, 100).unwrap();
        let decoded = turbojpeg::decompress(&packet[16..], turbojpeg::PixelFormat::BGRA).unwrap();
        assert_eq!((decoded.width, decoded.height), (17, 17));
        for y in 0..decoded.height {
            for x in 0..decoded.width {
                let source = ((rect.y as usize + y) * stride as usize + rect.x as usize + x) * 4;
                let target = y * decoded.pitch + x * 4;
                for channel in 0..3 {
                    assert!(
                        pixels[source + channel].abs_diff(decoded.pixels[target + channel]) <= 3,
                        "wrong BGRA channel {channel} at ({x}, {y})"
                    );
                }
                assert_eq!(decoded.pixels[target + 3], 255);
            }
        }
        for alpha in pixels.iter_mut().skip(3).step_by(4) {
            *alpha = 255;
        }
        assert_eq!(
            encoder.encode_rect(&pixels, stride, rect, 100).unwrap(),
            packet,
            "capture padding/alpha must not affect JPEG colors"
        );
    }
    #[test]
    fn turbojpeg_reuses_the_encoder_across_quality_sampling_and_size_changes() {
        let image = turbojpeg::Image::mandelbrot(23, 21, turbojpeg::PixelFormat::BGRA);
        let mut encoder = JpegEncoder::new().unwrap();
        for (quality, width, height) in [(70, 17, 19), (100, 23, 21), (89, 1, 1), (90, 3, 5)] {
            let packet = encoder
                .encode_rect(
                    &image.pixels,
                    (image.pitch / 4) as u32,
                    Rect {
                        x: 0,
                        y: 0,
                        width,
                        height,
                    },
                    quality,
                )
                .unwrap();
            let header = turbojpeg::read_header(&packet[16..]).unwrap();
            assert_eq!(
                (header.width, header.height),
                (width as usize, height as usize)
            );
            assert_eq!(
                header.subsamp,
                if quality < 90 {
                    turbojpeg::Subsamp::Sub2x2
                } else {
                    turbojpeg::Subsamp::None
                }
            );
            assert!(!header.is_progressive);
            assert!(packet.len() <= MAX_JPEG_BYTES);
        }
        let rect = Rect {
            x: 0,
            y: 0,
            width: 23,
            height: 21,
        };
        let stride = (image.pitch / 4) as u32;
        for (requested, clamped) in [(0, 10), (255, 100)] {
            assert_eq!(
                encoder
                    .encode_rect(&image.pixels, stride, rect, requested)
                    .unwrap(),
                encoder
                    .encode_rect(&image.pixels, stride, rect, clamped)
                    .unwrap()
            );
        }
    }
    #[test]
    fn turbojpeg_retains_scratch_and_cached_settings_across_small_damage_rectangles() {
        let image = turbojpeg::Image::mandelbrot(128, 96, turbojpeg::PixelFormat::BGRA);
        let full = Rect {
            x: 0,
            y: 0,
            width: 128,
            height: 96,
        };
        let mut encoder = JpegEncoder::new().unwrap();
        let packet = encoder.encode_rect(&image.pixels, 128, full, 70).unwrap();
        let (len, capacity, ptr) = (
            encoder.buffer.len(),
            encoder.buffer.capacity(),
            encoder.buffer.as_ptr(),
        );
        let full_limit = encoder.buffer_limit;
        assert_eq!(encoder.quality, Some(70));
        assert_eq!(
            encoder.encode_rect(&image.pixels, 128, full, 70).unwrap(),
            packet
        );
        assert_eq!(encoder.buffer_limit, full_limit);

        let tiny = Rect {
            x: 127,
            y: 95,
            width: 1,
            height: 1,
        };
        let tiny_packet = encoder.encode_rect(&image.pixels, 128, tiny, 70).unwrap();
        let tiny_limit = encoder.buffer_limit.unwrap();
        assert!(tiny_limit.bytes < len, "exercise a smaller output slice");
        assert!(tiny_packet.len() <= tiny_limit.bytes + 16);
        assert_eq!(encoder.buffer.len(), len);
        assert_eq!(encoder.buffer.capacity(), capacity);
        assert_eq!(encoder.buffer.as_ptr(), ptr);
        encoder.encode_rect(&image.pixels, 128, tiny, 89).unwrap();
        assert_eq!(encoder.quality, Some(89));
        assert_eq!(encoder.buffer_limit, Some(tiny_limit));
        encoder.encode_rect(&image.pixels, 128, tiny, 90).unwrap();
        assert_eq!(encoder.quality, Some(90));
        assert_eq!(
            encoder.buffer_limit.unwrap().subsamp,
            turbojpeg::Subsamp::None
        );
        assert_eq!(
            encoder.encode_rect(&image.pixels, 128, full, 70).unwrap(),
            packet
        );
        assert_eq!(encoder.buffer_limit, full_limit);
        assert_eq!(encoder.buffer.len(), len);
        assert_eq!(encoder.buffer.capacity(), capacity);
        assert_eq!(encoder.buffer.as_ptr(), ptr);
    }
    #[test]
    fn turbojpeg_rejects_invalid_output_limits_before_allocating_scratch() {
        let pixels = [0; 4 * 4 * 4];
        let image = turbojpeg::Image {
            pixels: &pixels[..],
            width: 4,
            pitch: 16,
            height: 4,
            format: turbojpeg::PixelFormat::BGRA,
        };
        let mut encoder = JpegEncoder::new().unwrap();
        for limit in [0, MAX_JPEG_BYTES - 15, usize::MAX] {
            let error = encoder.compress_bounded(image, limit).unwrap_err();
            assert!(error.contains("Invalid JPEG frame buffer limit"));
            assert_eq!(encoder.buffer.capacity(), 0);
            assert!(encoder.buffer.is_empty());
            assert_eq!(encoder.quality, None);
            assert_eq!(encoder.buffer_limit, None);
        }
    }
    #[test]
    fn turbojpeg_rejects_invalid_capture_bounds_before_native_compression() {
        let pixels = [0; 16 * 16 * 4];
        let valid = Rect {
            x: 0,
            y: 0,
            width: 16,
            height: 16,
        };
        let mut encoder = JpegEncoder::new().unwrap();
        for rect in [
            Rect { width: 0, ..valid },
            Rect { height: 0, ..valid },
            Rect { x: 1, ..valid },
            Rect { y: 1, ..valid },
            Rect {
                x: u32::MAX,
                width: 1,
                ..valid
            },
            Rect {
                y: u32::MAX,
                height: 1,
                ..valid
            },
            Rect {
                width: 65_536,
                ..valid
            },
            Rect {
                width: 4096,
                height: 4096,
                ..valid
            },
        ] {
            assert!(
                encoder.encode_rect(&pixels, 16, rect, 70).is_err(),
                "{rect:?}"
            );
        }
        for stride in [0, u32::MAX] {
            assert!(encoder.encode_rect(&pixels, stride, valid, 70).is_err());
        }
        assert!(
            encoder
                .encode_rect(&pixels[..pixels.len() - 1], 16, valid, 70)
                .is_err()
        );
        assert!(
            encoder
                .encode_rect(&pixels[..pixels.len() - 64], 16, valid, 70)
                .is_err()
        );
    }
    #[test]
    fn turbojpeg_output_growth_is_bounded_and_recovers_after_overflow() {
        let mut seed = 42u32;
        let pixels: Vec<u8> = (0..128 * 96 * 4)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as u8
            })
            .collect();
        let mut encoder = JpegEncoder::new().unwrap();
        let error = encoder
            .compress_bounded(
                turbojpeg::Image {
                    pixels: &pixels,
                    width: 128,
                    pitch: 128 * 4,
                    height: 96,
                    format: turbojpeg::PixelFormat::BGRA,
                },
                128,
            )
            .unwrap_err();
        assert!(error.contains("frame buffer limit"));
        assert_eq!(encoder.buffer.len(), 128);
        assert_eq!(encoder.buffer.capacity(), 128);
        let packet = encoder
            .encode_rect(
                &pixels,
                128,
                Rect {
                    x: 0,
                    y: 0,
                    width: 128,
                    height: 96,
                },
                100,
            )
            .unwrap();
        assert!(packet.len() > 4096, "noisy frame exercises buffer growth");
        assert!(encoder.buffer.len() <= MAX_JPEG_BYTES - 16);
        assert!(encoder.buffer.capacity() <= MAX_JPEG_BYTES - 16);
        let decoded = turbojpeg::decompress(&packet[16..], turbojpeg::PixelFormat::RGB).unwrap();
        assert_eq!((decoded.width, decoded.height), (128, 96));
    }
    #[test]
    fn capture_config_bounds_and_session() {
        let mut c = CaptureConfig::default();
        c.update(&json!({"fps":1000,"quality":"2","scale":0,"monitor":-8,"session_id":42}));
        assert_eq!(c.fps, config::MAX_REMOTE_FPS);
        assert_eq!(c.quality, 10);
        assert_eq!(c.monitor, 1);
        assert_eq!(c.scale, 0.1);
        assert_eq!(c.session_id, Some(42));
        c.update(&json!({"session_id":null}));
        assert_eq!(c.session_id, None);
    }
    #[test]
    fn capture_resolution_fits_native_aspect_and_survives_agent_forwarding() {
        let mut c = CaptureConfig::default();
        assert_eq!(c.frame_window, 1);
        c.update(&json!({"resolution":"1280x720", "frame_ack":true, "frame_window":999,"fps":100}));
        let mut agent = CaptureConfig::default();
        agent.update(&c.json());
        assert_eq!(agent.frame_window, 8);
        assert_eq!(agent.fps, 100);
        assert_eq!(capture_scale(1920, 1080, 0.7, agent.resolution), 2. / 3.);
        assert_eq!(capture_scale(1200, 1600, 0.7, agent.resolution), 0.45);
        assert_eq!(capture_scale(640, 480, 0.7, agent.resolution), 1.);
        agent.update(&json!({"resolution":"auto", "frame_window":0}));
        assert_eq!(capture_scale(640, 480, 0.7, agent.resolution), 0.7);
        assert_eq!(agent.frame_window, 1);
    }
    #[test]
    fn old_viewer_preferences_use_jpeg_and_keep_capture_settings() {
        let mut c = CaptureConfig::default();
        c.update(&json!({"fps":30,"quality":81,"frame_ack":true,"frame_window":2}));
        for codec in ["raw", "h264", "h265", "av1", "unknown"] {
            c.update(&json!({"codec":codec,"encoder":"legacy","preset":"balanced"}));
            let forwarded = c.json();
            assert_eq!(forwarded["codec"], "jpeg");
            assert_eq!(forwarded["encoder"], "builtin");
            assert_eq!(forwarded["preset"], "auto");
            assert_eq!(forwarded["fps"], 30);
            assert_eq!(forwarded["quality"], 81);
            assert_eq!(forwarded["frame_window"], 2);
        }
    }
    #[test]
    fn encoder_only_update_restarts_negotiated_video_without_upgrading_legacy_clients() {
        let mut cfg = CaptureConfig::default();
        cfg.update(&json!({"encoder":"rust"}));
        assert!(cfg.h264.is_none());
        cfg.update(&json!({"codec":"h264","video_protocol":1,"encoder":"libx264"}));
        let before = cfg.encoder_identity();
        cfg.update(&json!({"encoder":"rust"}));
        assert_eq!(cfg.h264, Some(remote_h264::EncoderChoice::Rust));
        assert_ne!(cfg.encoder_identity(), before);
        let mut agent = CaptureConfig::default();
        agent.update(&cfg.json());
        assert_eq!(agent.encoder_identity(), cfg.encoder_identity());
        cfg.update(&json!({"encoder":"unknown"}));
        assert_eq!(cfg.json()["codec"], "jpeg");
    }
    #[test]
    fn h264_requires_explicit_protocol_and_survives_session_agent_forwarding() {
        for encoder in [
            "auto",
            "cpu",
            "gpu",
            "libx264",
            "h264_nvenc",
            "h264_qsv",
            "h264_amf",
            "h264_vaapi",
        ] {
            let mut cfg = CaptureConfig::default();
            cfg.update(&json!({"codec":"h264","encoder":encoder}));
            assert!(cfg.h264.is_none());
            cfg.update(&json!({"codec":"h264","encoder":encoder,"video_protocol":1,"frame_ack":true,"frame_window":1}));
            assert!(cfg.h264.is_some());
            let mut forwarded = CaptureConfig::default();
            forwarded.update(&cfg.json());
            assert_eq!(forwarded.h264, cfg.h264);
            assert_eq!(forwarded.frame_window, 1);
            forwarded.update(&json!({"fps":60}));
            assert_eq!(
                forwarded.h264, cfg.h264,
                "capture-only changes preserve negotiation"
            );
            forwarded.update(&json!({"codec":"jpeg"}));
            assert!(forwarded.h264.is_none());
        }
        for value in [
            json!({"codec":"h264","video_protocol":2}),
            json!({"codec":"h264","video_protocol":1,"encoder":"libx264 -i /etc/passwd"}),
        ] {
            let mut cfg = CaptureConfig::default();
            cfg.update(&value);
            assert!(cfg.h264.is_none());
        }
    }
    #[test]
    fn socket_actions_keep_the_connection_destination_and_pointer_type() {
        let cfg = CaptureConfig {
            monitor: 3,
            session_id: Some(42),
            ..Default::default()
        };
        let input = json!({"type":"input","id":1,"data":{
            "action":"mousedown","type":"touch","button":"left",
            "monitor":3,"session_id":42
        }});
        let (id, data) = socket_input(&input, &cfg).unwrap();
        assert_eq!(id, 1);
        assert_eq!(data["type"], "touch");
        for field in ["monitor", "session_id"] {
            let mut wrong = input.clone();
            wrong["data"][field] = if field == "monitor" {
                json!(4)
            } else {
                json!(43)
            };
            assert!(matches!(
                socket_input(&wrong, &cfg),
                Err(ApiError(StatusCode::CONFLICT, _))
            ));
        }
        for id in [0u64, 9_007_199_254_740_992] {
            let mut invalid = input.clone();
            invalid["id"] = json!(id);
            assert!(socket_input(&invalid, &cfg).is_err());
        }
    }
    #[test]
    fn disconnect_cleanup_tracks_only_successful_mouse_presses() {
        let mut held = HashMap::new();
        let cfg = CaptureConfig {
            allow_input: false,
            ..Default::default()
        };
        let press = || {
            (
                cfg.clone(),
                json!({
                    "action":"mousedown",
                    "button":"left",
                    "x_percent":0.5,
                    "y_percent":0.5
                }),
            )
        };
        update_held_buttons(&mut held, "mousedown", "left", false, Some(press()));
        assert!(
            held.is_empty(),
            "a denied press is not released during disconnect cleanup"
        );
        update_held_buttons(&mut held, "mousedown", "left", true, Some(press()));
        assert_eq!(held.len(), 1);
        update_held_buttons(&mut held, "mouseup", "left", false, None);
        assert_eq!(held.len(), 1, "failed release remains eligible for cleanup");
        update_held_buttons(&mut held, "mouseup", "left", true, None);
        assert!(held.is_empty());
    }
    #[test]
    fn invalid_targets_never_default_to_the_local_display() {
        for session in [json!(0), json!(-1), json!(47536), json!(1.5), json!("1")] {
            let target = json!({"session_id":session,"action":"click"});
            assert!(validate_desktop_target(&target).is_err());
            assert!(validate_action(&target).is_err());
        }
        for monitor in [json!(0), json!(257), json!(1.5), json!("bad"), json!("NaN")] {
            let target = json!({"monitor":monitor,"action":"click"});
            assert!(validate_desktop_target(&target).is_err());
            assert!(validate_action(&target).is_err());
        }
        let mut cfg = CaptureConfig {
            monitor: 2,
            ..Default::default()
        };
        let invalid: ClipboardWrite =
            serde_json::from_value(json!({"monitor":0,"text":""})).unwrap();
        assert!(invalid.apply_target(&mut cfg).is_err());
        assert_eq!(cfg.monitor, 2);
        for target in [
            json!({}),
            json!({"monitor":"1","session_id":null}),
            json!({"monitor":256,"session_id":47535}),
        ] {
            assert!(validate_desktop_target(&target).is_ok());
        }
    }
    #[test]
    fn clipboard_query_can_clear_an_old_windows_session() {
        let state = RemoteState::with_config(config::RemoteDesktopConfig::default());
        let headers = HeaderMap::new();
        remember(
            &state,
            &browser_key(&headers),
            &CaptureConfig {
                monitor: 2,
                session_id: Some(42),
                ..Default::default()
            },
        );
        let cfg = request_selection(
            &state,
            &headers,
            &HashMap::from([
                ("monitor".into(), "1".into()),
                ("session_id".into(), "null".into()),
            ]),
        )
        .unwrap();
        assert_eq!(cfg.monitor, 1);
        assert_eq!(cfg.session_id, None);
        for value in ["-1", "0", "47536", "malformed"] {
            let query = HashMap::from([("session_id".into(), value.to_owned())]);
            assert!(matches!(
                request_selection(&state, &headers, &query),
                Err(ApiError(StatusCode::BAD_REQUEST, _))
            ));
            assert!(validate_action(&json!({"action":"click","session_id":value})).is_err());
        }
        assert_eq!(selection(&state, &headers).session_id, Some(42));
    }
    #[test]
    fn input_connection_rejects_another_source_with_the_same_monitor() {
        let cfg = CaptureConfig {
            source: Some("a".repeat(64)),
            ..Default::default()
        };
        let mut input = json!({"id":1,"data":{"action":"key","key":"Enter","monitor":1,"source":"b".repeat(64)}});
        assert!(matches!(
            socket_input(&input, &cfg),
            Err(ApiError(StatusCode::CONFLICT, _))
        ));
        input["data"]["source"] = json!(cfg.source);
        assert!(socket_input(&input, &cfg).is_ok());
        input["data"]["source"] = Value::Null;
        assert!(matches!(
            socket_input(&input, &cfg),
            Err(ApiError(StatusCode::CONFLICT, _))
        ));
    }
    #[cfg(not(windows))]
    #[test]
    fn remembered_source_keeps_its_provider_when_default_backend_changes() {
        let state = RemoteState::with_config(config::RemoteDesktopConfig {
            backend: "x11".into(),
            ..Default::default()
        });
        let headers = HeaderMap::new();
        let mut cfg = capture_config(&state);
        cfg.source = Some("a".repeat(64));
        cfg.environment.display = Some(":42.1".into());
        remember(&state, &browser_key(&headers), &cfg);
        state.desktop_config.lock().unwrap().backend = "wayland".into();
        let selected = selection(&state, &headers);
        assert_eq!(selected.backend, "x11");
        assert_eq!(selected.environment.display.as_deref(), Some(":42.1"));
        let request = request_selection(
            &state,
            &headers,
            &HashMap::from([("source".into(), "b".repeat(64))]),
        )
        .unwrap();
        assert_eq!(request.source, Some("b".repeat(64)));
        assert_eq!(selection(&state, &headers).source, cfg.source);
    }
    #[cfg(not(windows))]
    #[test]
    fn legacy_stream_retains_its_source_pin_until_an_explicit_reset_or_backend_change() {
        let state = RemoteState::with_config(config::RemoteDesktopConfig::default());
        let headers = HeaderMap::new();
        let mut cfg = capture_config(&state);
        cfg.backend = "x11".into();
        cfg.environment.display = Some(":42.1".into());
        cfg.resolved_source = Some(("a".repeat(64), "auto".into()));
        remember(&state, &browser_key(&headers), &cfg);
        let mut selected = selection(&state, &headers);
        assert_eq!(selected.source, None);
        assert_eq!(selected.json()["source"], Value::Null);
        assert_eq!(selected.resolved_source, cfg.resolved_source);
        assert_eq!(selected.environment.display, cfg.environment.display);
        selected.update(&json!({"fps":30}));
        assert_eq!(selected.resolved_source, cfg.resolved_source);
        selected.update(&json!({"source":null}));
        assert!(selected.resolved_source.is_none());
        state.desktop_config.lock().unwrap().backend = "wayland".into();
        let changed = selection(&state, &headers);
        assert!(changed.resolved_source.is_none());
        assert_eq!(changed.backend, "wayland");
    }
    #[cfg(not(windows))]
    #[test]
    fn remembered_display_uses_current_capture_backend_and_permission() {
        let state = RemoteState::with_config(config::RemoteDesktopConfig {
            backend: "x11".into(),
            ..Default::default()
        });
        let headers = HeaderMap::new();
        let mut remembered = capture_config(&state);
        remembered.monitor = 2;
        remember(&state, &browser_key(&headers), &remembered);
        {
            let mut settings = state.desktop_config.lock().unwrap();
            settings.backend = "wayland".into();
            settings.allow_input = true;
        }
        let cfg = selection(&state, &headers);
        assert_eq!(cfg.monitor, 2);
        assert_eq!(cfg.backend, "wayland");
        assert_eq!(cfg.environment.backend, "wayland");
        assert!(cfg.allow_input);
    }
    #[cfg(not(windows))]
    #[test]
    fn browser_capture_provider_caches_are_isolated_and_shared_with_control_requests() {
        let state = RemoteState::with_config(config::RemoteDesktopConfig::default());
        let mut first_headers = HeaderMap::new();
        first_headers.insert("cookie", "winmng_session=first-viewer".parse().unwrap());
        let mut second_headers = HeaderMap::new();
        second_headers.insert("cookie", "winmng_session=second-viewer".parse().unwrap());
        let first = selection(&state, &first_headers);
        *first.environment.selected_backend.lock().unwrap() = Some("x11".into());
        let second = selection(&state, &second_headers);
        *second.environment.selected_backend.lock().unwrap() = Some("wayland".into());
        let first_control = selection_for_key(&state, &browser_key(&first_headers));
        assert!(Arc::ptr_eq(
            &first.environment.selected_backend,
            &first_control.environment.selected_backend
        ));
        assert!(!Arc::ptr_eq(
            &first.environment.selected_backend,
            &second.environment.selected_backend
        ));
        assert_eq!(
            first_control
                .environment
                .selected_backend
                .lock()
                .unwrap()
                .as_deref(),
            Some("x11")
        );
        assert_eq!(
            selection(&state, &second_headers)
                .environment
                .selected_backend
                .lock()
                .unwrap()
                .as_deref(),
            Some("wayland")
        );
        assert!(
            state
                .desktop_environment
                .selected_backend
                .lock()
                .unwrap()
                .is_none()
        );
    }
    #[test]
    fn new_browser_selections_stay_bounded() {
        let state = RemoteState::with_config(config::RemoteDesktopConfig::default());
        for index in 0..1030 {
            selection_for_key(&state, &format!("viewer-{index}"));
        }
        let selected = state.selected.lock().unwrap();
        assert_eq!(selected.len(), 1024);
        assert!(selected.contains_key("viewer-1029"));
    }
    #[tokio::test]
    async fn disabled_socket_input_cannot_override_permission_and_operations_are_bounded() {
        let state = Arc::new(RemoteState::with_config(
            config::RemoteDesktopConfig::default(),
        ));
        let cfg = CaptureConfig {
            allow_input: true,
            ..Default::default()
        };
        let result = execute_desktop_input(
            state.clone(),
            cfg,
            json!({"action":"click","allow_input":true}),
            false,
        )
        .await;
        assert!(matches!(result, Err(ApiError(StatusCode::FORBIDDEN, _))));
        let held: Vec<_> = (0..8).map(|_| desktop_operation(&state).unwrap()).collect();
        assert!(matches!(
            desktop_operation(&state),
            Err(ApiError(StatusCode::TOO_MANY_REQUESTS, _))
        ));
        drop(held);
        assert_eq!(state.desktop_operations.available_permits(), 8);
    }
    #[test]
    fn manager_desktop_upgrades_require_revocable_sessions_but_private_agents_do_not() {
        let source = include_str!("backend.rs");
        let handlers = source
            .split_once("async fn rdp(")
            .unwrap()
            .1
            .split_once("async fn rdp_input_socket(")
            .unwrap()
            .0
            .split_whitespace()
            .collect::<String>();
        assert_eq!(
            handlers
                .matches("axum::Extension(lease):axum::Extension<crate::auth::SessionLease>")
                .count(),
            2
        );
        assert!(
            handlers.contains("lease.run_until_revoked(rdp_socket(socket,state.remote,key,false))")
        );
        assert!(
            handlers.contains(
                "lease.run_until_revoked(rdp_input_socket(socket,state.remote,key,false))"
            )
        );
        let agents = source
            .split_once("async fn agent_rdp(")
            .unwrap()
            .1
            .split_once("async fn agent_screenshot(")
            .unwrap()
            .0;
        assert!(!agents.contains("SessionLease"));
        assert!(!agents.contains("run_until_revoked"));
    }
    #[tokio::test]
    async fn previous_ack_releases_capture_credit_and_bytes_during_a_blocked_video_write() {
        let state = Arc::new(RemoteState::with_config(Default::default()));
        let (config, mut observer) = watch::channel(CaptureConfig {
            frame_ack: true,
            frame_window: 2,
            ..Default::default()
        });
        let (frames, rx) = mpsc::channel(2);
        let credits = Arc::new(Semaphore::new(2));
        let budget = Arc::new(Semaphore::new(FRAME_BYTE_BUDGET));
        let reserve = || budget.clone().try_acquire_many_owned(MAX_JPEG_BYTES as u32);
        let first = reserve().unwrap();
        let second = reserve().unwrap();
        assert!(reserve().is_err());
        for (bytes, len) in [(first, 19), (second, 43)] {
            let frame = DesktopFrame {
                credit: credits.clone().try_acquire_owned().unwrap(),
                packet: vec![0; len],
                size: None,
                format: None,
                fallback: None,
            };
            let queued = QueuedFrame::new(frame, bytes).unwrap();
            assert_eq!(queued.bytes.num_permits(), len);
            assert!(frames.try_send(Ok(queued)).is_ok());
        }
        assert_eq!(budget.available_permits(), FRAME_BYTE_BUDGET - 62);

        // The sink accepts the first frame immediately, and holds the second
        // binary write open until the test explicitly allows it to complete.
        let (observed, mut sent) = mpsc::channel(8);
        let gate = Arc::new(Semaphore::new(0));
        let sink = futures_util::sink::unfold(
            (observed, gate.clone()),
            |(observed, gate), msg| async move {
                let blocked = matches!(&msg, Message::Binary(b) if b.len() == 43);
                observed.send(msg).await.unwrap();
                if blocked {
                    gate.acquire().await.unwrap().forget();
                }
                Ok::<_, ()>((observed, gate))
            },
        );
        let (input, incoming) = mpsc::channel::<Message>(4);
        let source = futures_util::stream::unfold(incoming, |mut rx| async move {
            rx.recv().await.map(|msg| (Ok::<_, ()>(msg), rx))
        });
        let channels = socket_input_worker(state.clone(), false, None);
        let stream = serve_video(
            (Box::pin(sink), Box::pin(source)),
            state,
            "test".into(),
            channels,
            config,
            rx,
        );
        let client = async move {
            for len in [19, 43] {
                assert!(matches!(sent.recv().await, Some(Message::Text(t)) if t == JPEG_FORMAT));
                assert!(matches!(sent.recv().await, Some(Message::Binary(b)) if b.len() == len));
            }
            assert_eq!(credits.available_permits(), 0);
            let ack = Message::Text(r#"{"type":"frame_ack"}"#.into());
            input.send(ack.clone()).await.unwrap();
            let first = credits.acquire().await.unwrap();
            assert_eq!(budget.available_permits(), FRAME_BYTE_BUDGET - 43);
            assert_eq!(credits.available_permits(), 0);
            // The second binary is visible to the peer, but flush is still
            // blocked. The refresh is a barrier proving the ACK was read.
            input.send(ack).await.unwrap();
            input
                .send(Message::Text(r#"{"type":"refresh"}"#.into()))
                .await
                .unwrap();
            observer.changed().await.unwrap();
            assert_eq!(credits.available_permits(), 0);
            assert_eq!(budget.available_permits(), FRAME_BYTE_BUDGET - 43);
            let ping = Message::Text(r#"{"type":"desktop_ping","id":7}"#.into());
            input.send(ping).await.unwrap();
            gate.add_permits(1);
            assert!(
                matches!(sent.recv().await, Some(Message::Text(t)) if t.contains("desktop_pong"))
            );
            let second = credits.acquire().await.unwrap();
            assert_eq!(budget.available_permits(), FRAME_BYTE_BUDGET);
            drop((first, second));
            input.send(Message::Close(None)).await.unwrap();
            frames.closed().await;
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(stream, client)
        })
        .await
        .unwrap();
    }
    #[tokio::test]
    async fn cancelled_socket_with_queued_input_releases_its_worker_permit() {
        let state = Arc::new(RemoteState::with_config(
            config::RemoteDesktopConfig::default(),
        ));
        let permit = state.input_streams.clone().try_acquire_owned().unwrap();
        let (input_tx, ack_rx) = socket_input_worker(state.clone(), false, Some(permit));
        // No native desktop is needed: cancellation must stop the worker even
        // with a full input queue and a sender that has not yet been dropped.
        for id in 0..32 {
            input_tx
                .try_send(SocketInput {
                    id,
                    data: json!({"action":"invalid"}),
                    cfg: CaptureConfig::default(),
                })
                .unwrap();
        }
        drop(ack_rx);
        tokio::time::timeout(Duration::from_secs(1), input_tx.closed())
            .await
            .unwrap();
        assert!(input_tx.is_closed());
        assert_eq!(state.input_streams.available_permits(), 8);
        assert_eq!(state.desktop_operations.available_permits(), 8);
    }
    #[tokio::test]
    async fn dedicated_input_connections_are_independent_bounded_and_keep_permissions() {
        use tokio_tungstenite::tungstenite::Message as ClientMessage;

        let state = Arc::new(RemoteState::with_config(
            config::RemoteDesktopConfig::default(),
        ));
        // Occupy every capture slot: control connections must not acquire or
        // wait for a video permit, even if all video streams are stalled.
        let _captures = state
            .captures
            .clone()
            .acquire_many_owned(MAX_CAPTURES as u32)
            .await
            .unwrap();
        let app = Router::new()
            .route(
                "/input",
                get(
                    |State(state): State<Arc<RemoteState>>, ws: WebSocketUpgrade| async move {
                        ws.max_message_size(64 * 1024).on_upgrade(move |socket| {
                            rdp_input_socket(socket, state, "test-input".into(), false)
                        })
                    },
                ),
            )
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut sockets = Vec::new();
        for index in 0..8 {
            let (mut socket, _) = tokio_tungstenite::connect_async(format!("ws://{address}/input"))
                .await
                .unwrap();
            socket
                .send(ClientMessage::Text(
                    json!({"monitor":1,"allow_input":true}).to_string().into(),
                ))
                .await
                .unwrap();
            let response = tokio::time::timeout(Duration::from_secs(1), socket.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let capabilities: Value = serde_json::from_str(response.to_text().unwrap()).unwrap();
            assert_eq!(capabilities["input_ack"], true);
            socket.send(ClientMessage::Text(json!({"type":"input","id":index+1,"data":{"action":"key","key":"Enter","allow_input":true}}).to_string().into())).await.unwrap();
            let response = tokio::time::timeout(Duration::from_secs(1), socket.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let ack: Value = serde_json::from_str(response.to_text().unwrap()).unwrap();
            assert_eq!(ack["id"], index + 1);
            assert_eq!(
                ack["status"], 403,
                "client config cannot grant input permission"
            );
            sockets.push(socket);
        }
        assert_eq!(state.input_streams.available_permits(), 0);
        assert_eq!(state.captures.available_permits(), 0);
        let (mut extra, _) = tokio_tungstenite::connect_async(format!("ws://{address}/input"))
            .await
            .unwrap();
        let response = tokio::time::timeout(Duration::from_secs(1), extra.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(response.to_text().unwrap().contains("Maximum eight"));
        for mut socket in sockets {
            let _ = socket.close(None).await;
        }
        tokio::time::timeout(Duration::from_secs(1), async {
            while state.input_streams.available_permits() != 8 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        server.abort();
        let _ = server.await;
    }
    #[tokio::test]
    async fn unavailable_clipboard_is_a_capability_response() {
        let response = clipboard_response(Err("No desktop session".into()));
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["available"], false);
        assert_eq!(value["text"], "");
        assert_eq!(
            input_ack(7, Err(err(StatusCode::CONFLICT, "other desktop")))["status"],
            409
        );
    }
    #[test]
    fn cookie_selection_ignores_other_cookies() {
        let mut a = HeaderMap::new();
        a.insert("cookie", "theme=dark; winmng_session=abc".parse().unwrap());
        let mut b = HeaderMap::new();
        b.insert("cookie", "winmng_session=abc; other=q".parse().unwrap());
        assert_eq!(browser_key(&a), browser_key(&b));
    }
    #[test]
    fn unicode_input_preserves_surrogate_pairs_and_vietnamese_marks() {
        let text = "Tiếng Việt a\u{301} 🎉";
        let codes = unicode_keys(text);
        let units: Vec<u16> = text.encode_utf16().collect();
        assert_eq!(codes.len(), units.len() * 2);
        for (events, unit) in codes.as_chunks::<2>().0.iter().zip(units) {
            assert_eq!(*events, [(0, unit, 4), (0, unit, 6)]);
        }
        assert_eq!(named_key("ArrowLeft"), Some(0x25));
        assert_eq!(named_key("F24"), Some(0x87));
        assert_eq!(named_key("F25"), None);
    }
    #[test]
    fn windows_navigation_uses_extended_key_events() {
        for name in [
            "ArrowLeft",
            "ArrowRight",
            "ArrowUp",
            "ArrowDown",
            "Home",
            "End",
            "PageUp",
            "PageDown",
            "Insert",
            "Delete",
            "Meta",
            "ContextMenu",
            "PrintScreen",
            "NumLock",
        ] {
            let vk = named_key(name).unwrap();
            assert_eq!(virtual_key(vk, false), (vk, 0, 1), "{name} down");
            assert_eq!(virtual_key(vk, true), (vk, 0, 3), "{name} up");
        }
        for name in [
            "Enter",
            "Backspace",
            "Tab",
            "Escape",
            "Control",
            "Shift",
            "Alt",
            "F12",
        ] {
            let vk = named_key(name).unwrap();
            assert_eq!(virtual_key(vk, false), (vk, 0, 0), "{name} down");
            assert_eq!(virtual_key(vk, true), (vk, 0, 2), "{name} up");
        }
    }
    #[test]
    fn actions_and_damage_rectangles_reject_invalid_bounds() {
        for data in [
            json!(null),
            json!([]),
            json!({"action":"text","text":""}),
            json!({"action":"text","text":"a".repeat(MAX_TEXT_BYTES+1)}),
            json!({"action":"scroll"}),
        ] {
            assert!(validate_action(&data).is_err());
        }
        assert!(validate_action(&json!({"action":"text","text":"Chào 🎉"})).is_ok());
        let pixels = vec![0; 4 * 4 * 4];
        for rect in [
            Rect {
                x: 3,
                y: 0,
                width: 2,
                height: 2,
            },
            Rect {
                x: 0,
                y: 3,
                width: 2,
                height: 2,
            },
            Rect {
                x: 0,
                y: 0,
                width: 0,
                height: 1,
            },
            Rect {
                x: u32::MAX,
                y: 0,
                width: 2,
                height: 2,
            },
        ] {
            assert!(encode_rect(&pixels, 4, rect, 70).is_err());
        }
        assert!(damage_rect(&pixels, &[], 0, 4, true).is_none());
        assert!(damage_rect(&pixels, &[], u32::MAX, u32::MAX, true).is_none());
    }
    #[tokio::test]
    async fn reused_session_agent_health_uses_its_original_port() {
        let state = Arc::new(RemoteState::with_config(
            config::RemoteDesktopConfig::default(),
        ));
        let token = "abcdef0123456789abcdef0123456789";
        state.tokens.lock().unwrap().insert(42, token.into());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let original_port = listener.local_addr().unwrap().port();
        let app = agent_router(state.clone(), token.into());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        // Model startup prewarming followed by separate video/input/control
        // requests. Each request proposes a new free port, but a running agent
        // is reused and must always be checked/routed on its original port.
        for _ in 0..3 {
            let (port, returned_token) = tokio::time::timeout(
                Duration::from_secs(2),
                agent_with_launcher(&state, 42, move |sid, launch_token: &str, candidate| {
                    assert_eq!(sid, 42);
                    assert_eq!(launch_token, token);
                    assert_ne!(candidate, original_port);
                    Ok(original_port)
                }),
            )
            .await
            .expect("health must not poll the unused candidate port")
            .unwrap();
            assert_eq!(port, original_port);
            assert_eq!(returned_token, token);
        }
        assert_eq!(state.captures.available_permits(), MAX_CAPTURES);
        assert_eq!(state.input_streams.available_permits(), 8);
        server.abort();
        let _ = server.await;
    }
    #[tokio::test]
    async fn agent_health_requires_the_launch_token() {
        let state = Arc::new(RemoteState::new(Path::new(".")));
        let token = "abcdef0123456789abcdef0123456789";
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, agent_router(state, token.into()))
                .await
                .unwrap()
        });
        let client = reqwest::Client::new();
        let url = format!("http://{address}/health");
        assert_eq!(
            client.get(&url).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client
                .get(&url)
                .header("X-Winmng-Agent-Token", "wrong")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client
                .get(&url)
                .header("X-Winmng-Agent-Token", token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
        server.abort();
    }
    #[cfg(not(windows))]
    #[tokio::test]
    async fn screenshot_uses_one_slot_and_releases_it_on_failure() {
        let state = Arc::new(RemoteState::new(Path::new(".")));
        let held = state
            .captures
            .clone()
            .try_acquire_many_owned(MAX_CAPTURES as u32)
            .unwrap();
        let result = screenshot_for_state(state.clone(), HeaderMap::new(), HashMap::new()).await;
        assert!(matches!(
            result,
            Err(ApiError(StatusCode::TOO_MANY_REQUESTS, _))
        ));
        assert_eq!(state.captures.available_permits(), 0);
        drop(held);
        assert_eq!(state.captures.available_permits(), MAX_CAPTURES);
    }
    #[cfg(not(windows))]
    #[tokio::test]
    async fn unsupported_backend_is_explicit() {
        // Use an explicitly unsupported input backend. A desktop may be
        // available on the test host; never inject input into its session.
        let environment = remote_linux::DesktopEnvironment {
            backend: "gpu".into(),
            ..Default::default()
        };
        assert!(matches!(
            remote_linux::action_in(&json!({"action":"click"}), &environment)
                .map_err(desktop_error),
            Err(ApiError(StatusCode::NOT_IMPLEMENTED, _))
        ));
        assert!(matches!(
            local_audio(None).await,
            Err(ApiError(StatusCode::NOT_IMPLEMENTED, _))
        ));
        assert!(crate::windows_agent::sessions().is_empty());
    }
}
