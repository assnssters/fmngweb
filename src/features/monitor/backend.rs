//! Desktop streaming with pure-Rust native codec (raw BGRA frames).
//! No external multimedia dependencies — pure Rust frame encoding.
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
#[path = "remote_codec.rs"]
mod remote_codec;
#[cfg(not(windows))]
#[path = "remote_linux.rs"]
mod remote_linux;
use remote_codec::NativeEncoder;
const MAX_CAPTURE_PIXELS: u64 = 8_388_608;
const MAX_TEXT_BYTES: usize = 4096;
const FRAME_STALL_TIMEOUT: Duration = Duration::from_secs(5);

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
async fn send_socket(socket: &mut WebSocket, message: Message) -> Result<(), ()> {
    let timeout = if matches!(message, Message::Binary(_)) {
        FRAME_STALL_TIMEOUT
    } else {
        Duration::from_secs(5)
    };
    tokio::time::timeout(timeout, socket.send(message))
        .await
        .map_err(|_| ())?
        .map_err(|_| ())
}

pub struct RemoteState {
    selected: Mutex<HashMap<String, (CaptureConfig, Instant)>>,
    tokens: Mutex<HashMap<u32, String>>,
    captures: Arc<Semaphore>,
    capture_waiters: Semaphore,
    input_streams: Arc<Semaphore>,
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
        }
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/ws/rdp", get(rdp))
        .route("/ws/rdp/input", get(rdp_input))
        .route("/api/rdp/screenshot", get(screenshot))
        .route("/api/monitor/list", get(monitor_list))
        .route("/api/monitor/action", post(action))
        .route("/api/clipboard", get(clipboard_get).post(clipboard_set))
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
    // Client-selected codec: "jpeg" (built-in) or "native" (pure Rust raw
    // frame, zero CPU). Unknown values fall back to JPEG.
    codec: String,
    // Client-selected encoder alias ("auto", "cpu", "native"). Ignored for JPEG.
    encoder: String,
    // Encoding preset: "auto" (server-chosen), "low-latency", "ultrafast",
    // "veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow".
    // Fast mode forces "ultrafast" depending on encoder.
    preset: String,
    // Fast mode: encode/decode at maximum speed. Overrides fps to the
    // configured fast cap, lowers quality, and forces the fastest preset so
    // remote desktop stays smooth on weak links.
    fast_mode: bool,
}
impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            fps: 25,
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
            codec: "jpeg".into(),
            encoder: "auto".into(),
            preset: "auto".into(),
            fast_mode: false,
        }
    }
}
fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}
fn capture_scale(width: u32, height: u32, scale: f64, resolution: Option<(u32, u32)>) -> f64 {
    match resolution {
        Some((w, h)) => (w as f64 / width as f64).min(h as f64 / height as f64).min(1.),
        None => scale,
    }
}
impl CaptureConfig {
    fn update(&mut self, v: &Value) {
        if let Some(codec) = v.get("codec").and_then(Value::as_str) {
            // Client-selected codec. "native" (pure Rust raw frame) or "jpeg"
            // (built-in). Unknown values fall back to JPEG.
            self.codec = codec.to_string();
            if self.codec != "native" && self.codec != "jpeg" {
                self.codec = "jpeg".into();
            }
        }
        if let Some(encoder) = v.get("encoder").and_then(Value::as_str) {
            self.encoder = encoder.to_string();
        }
        if let Some(preset) = v.get("preset").and_then(Value::as_str) {
            self.preset = preset.to_string();
        }
        if let Some(fast) = v.get("fast_mode").and_then(Value::as_bool) {
            self.fast_mode = fast;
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
                Value::String(s) => Some(s.clone()),
                _ => Some("invalid-source".into()),
            };
        }
    }
    fn json(&self) -> Value {
        let resolution = self.resolution.map_or_else(|| "auto".into(), |(w, h)| format!("{w}x{h}"));
        // Only "native" (pure Rust raw frame) or "jpeg" (built-in) are real
        // codecs. Unknown values fall back to JPEG.
        let is_native = self.codec == "native";
        let codec = if is_native { "native" } else { "jpeg" };
        let encoder = if is_native { self.encoder.as_str() } else { "builtin" };
        let preset = if is_native { self.preset.as_str() } else { "auto" };
        let mut value = json!({"fps":self.fps,"quality":self.quality,"monitor":self.monitor,"scale":self.scale,"resolution":resolution,"backend":self.backend,"session_id":self.session_id,"source":self.source,"allow_input":self.allow_input,"frame_ack":self.frame_ack,"frame_window":self.frame_window,"codec":codec,"encoder":encoder,"preset":preset,"fast_mode":self.fast_mode});
        if is_native {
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
        frame_window: 1,
        codec: "jpeg".into(),
        encoder: "auto".into(),
        preset: "auto".into(),
        fast_mode: false,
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
            if cfg.resolved_source.as_ref().is_some_and(|(_, backend)| backend != &defaults.backend) {
                cfg.resolved_source = None;
                #[cfg(not(windows))]
                { cfg.environment = defaults.environment; }
            }
            cfg.backend = defaults.backend;
            #[cfg(not(windows))]
            { cfg.environment.backend = cfg.backend.clone(); }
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
) -> CaptureConfig {
    let mut cfg = selection(state, headers);
    let mut fields = serde_json::Map::new();
    for name in ["monitor", "session_id"] {
        if let Some(value) = query.get(name) {
            fields.insert(
                name.into(),
                if value.is_empty() || value == "null" {
                    Value::Null
                } else {
                    value.parse::<u64>().map(Value::from).unwrap_or(Value::Null)
                },
            );
        }
    }
    for name in ["source", "scale", "quality", "resolution"] {
        if let Some(value) = query.get(name) {
            fields.insert(name.into(), if value.is_empty() || value == "null" { Value::Null } else { Value::String(value.clone()) });
        }
    }
    cfg.update(&Value::Object(fields));
    cfg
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
            sources.iter().find(|s| backend == "auto" || backend == s.environment.backend)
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
    if target.monitor != cfg.monitor || target.session_id != cfg.session_id || target.source != cfg.source {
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
    tokio::task::spawn_blocking(move || crate::windows_agent::ensure_agent(sid, &t, port))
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
    let bytes = bounded_body(resp, 8 * 1024 * 1024).await?;
    Ok((status, [("Content-Type", "application/json")], bytes).into_response())
}
async fn monitor_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let remote = state.remote;
    let _ = headers;
    let backend = query.get("backend").cloned().unwrap_or_else(|| capture_config(&remote).backend);
    #[cfg(not(windows))]
    {
        let sources = remote.discovery.sources(&remote.desktop_environment, query.get("refresh").is_some_and(|s| s == "1" || s == "true"))
            .await.map_err(desktop_error)?;
        let backend = remote_linux::requested_backend(&backend);
        let mut items = Vec::new();
        for source in sources {
            if backend != "auto" && backend != source.environment.backend { continue; }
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
async fn rdp(State(state): State<AppState>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    let key = browser_key(&headers);
    ws.max_message_size(64 * 1024)
        .on_upgrade(move |socket| rdp_socket(socket, state.remote, key, false))
}
async fn rdp_input(
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let key = browser_key(&headers);
    ws.max_message_size(64 * 1024)
        .on_upgrade(move |socket| rdp_input_socket(socket, state.remote, key, false))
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
    let Ok(Some(Ok(Message::Text(text)))) =
        tokio::time::timeout(Duration::from_secs(3), socket.recv()).await
    else {
        return;
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return;
    };
    cfg.update(&value);
    if local_only {
        cfg.allow_input = value["allow_input"].as_bool().unwrap_or(false);
    }
    if let Err(error) = resolve_selection(&state, &mut cfg).await {
        let _ = send_socket(&mut socket, Message::Text(json!({"error":error.1,"code":"capture_error"}).to_string().into())).await;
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
    if send_socket(
        &mut socket,
        Message::Text(
            json!({"type":"capabilities","input_ws":true,"input_ack":true})
                .to_string()
                .into(),
        ),
    )
    .await
    .is_err()
    {
        return;
    }
    let (input_tx, mut ack_rx) = socket_input_worker(state, local_only, Some(permit));
    loop {
        tokio::select! {
            ack = ack_rx.recv() => match ack {
                Some(ack) => if send_socket(&mut socket, Message::Text(ack.to_string().into())).await.is_err() { break; },
                None => break,
            },
            incoming = socket.recv() => match incoming {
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
    drop(ack_rx);
    drop(input_tx);
}

fn socket_input_worker(
    state: Arc<RemoteState>,
    local_only: bool,
    permit: Option<OwnedSemaphorePermit>,
) -> (mpsc::Sender<SocketInput>, mpsc::Receiver<Value>) {
    let (input_tx, mut input_rx) = mpsc::channel::<SocketInput>(32);
    let (ack_tx, ack_rx) = mpsc::channel::<Value>(32);
    tokio::spawn(async move {
        let _permit = permit;
        let mut held = HashMap::<String, (CaptureConfig, Value)>::new();
        while let Some(input) = input_rx.recv().await {
            if ack_tx.is_closed() {
                break;
            }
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
            if ack_tx.send(input_ack(input.id, result)).await.is_err() {
                break;
            }
        }
        for (_, (mut cfg, mut release)) in held {
            cfg.allow_input = true;
            release["action"] = json!("mouseup");
            let _ = execute_desktop_input(state.clone(), cfg, release, true).await;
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
    tokio::time::timeout(Duration::from_millis(500), state.captures.clone().acquire_owned())
        .await.ok()?.ok()
}

async fn rdp_socket(mut socket: WebSocket, state: Arc<RemoteState>, key: String, local_only: bool) {
    let mut cfg = selection_for_key(&state, &key);
    // Flow control belongs to this socket. A second tab may be an older client.
    cfg.frame_ack = false;
    cfg.frame_window = 1;
    cfg.resolution = None;
    if let Ok(Some(Ok(Message::Text(t)))) =
        tokio::time::timeout(Duration::from_secs(3), socket.recv()).await
        && let Ok(v) = serde_json::from_str::<Value>(&t)
    {
        cfg.update(&v);
        // Agent sockets already require the manager's private launch token.
        if local_only {
            cfg.allow_input = v["allow_input"].as_bool().unwrap_or(false);
        }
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
        let _ = send_socket(&mut socket, Message::Text(json!({"error":error.1,"code":"capture_error"}).to_string().into())).await;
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
    if send_socket(
        &mut socket,
        Message::Text(
            json!({"type":"capabilities","input_ws":true,"input_ack":true,"input_ws_path":"/ws/rdp/input","frame_ack":frame_ack,"frame_window":window,"video_protocol":1})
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
    let (frames_tx, mut frames_rx) = mpsc::channel(window);
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        capture_loop(config_rx, frames_tx, window);
    });
    // One sequential worker keeps keys and button transitions in order while
    // the socket remains free to receive acknowledgements and configuration.
    let (input_tx, mut ack_rx) = socket_input_worker(state.clone(), local_only, None);
    // One permit follows a frame through encoding, the channel, the socket and
    // browser decode. Only the send time and permit are retained after sending.
    let mut awaiting = VecDeque::<(Instant, OwnedSemaphorePermit)>::with_capacity(window);
    loop {
        let deadline = awaiting.front().map_or_else(Instant::now, |entry| entry.0) + FRAME_STALL_TIMEOUT;
        tokio::select! {
            frame=frames_rx.recv()=>match frame {
                Some(Ok(frame))=>{
                    if let Some((width,height))=frame.size
                        && send_socket(&mut socket,Message::Text(json!({"type":"desktop_size","width":width,"height":height}).to_string().into())).await.is_err(){break}
                    if let Some(reason) = frame.fallback
                        && send_socket(&mut socket,Message::Text(json!({"type":"codec_fallback","requested_codec":"h264","codec":"jpeg","reason":reason}).to_string().into())).await.is_err(){break}
                    let format = frame.format.map_or_else(|| json!("native"), |format| json!(format.to_string()));
                    if send_socket(&mut socket,Message::Text(format.as_str().unwrap_or("native").into())).await.is_err(){break}
                    if send_socket(&mut socket,Message::Binary(frame.packet.into())).await.is_err(){break}
                    if frame_ack { awaiting.push_back((Instant::now(), frame.credit)); }
                },
                Some(Err((code,e)))=>{let _=send_socket(&mut socket,Message::Text(json!({"error":e,"code":code}).to_string().into())).await;break},None=>break},
            ack=ack_rx.recv()=>if let Some(ack)=ack
                && send_socket(&mut socket,Message::Text(ack.to_string().into())).await.is_err(){break},
            _=tokio::time::sleep_until(deadline.into()), if !awaiting.is_empty()=>break,
            input=socket.recv()=>match input {
                Some(Ok(Message::Text(t)))=>if let Ok(v)=serde_json::from_str::<Value>(&t){
                    match v["type"].as_str() {
                        Some("frame_ack")=>{ awaiting.pop_front(); },
                        Some("input")=>{
                            let cfg=config_tx.borrow().clone();
                            let id=v["id"].as_u64().unwrap_or(0);
                            let result=socket_input(&v,&cfg).and_then(|(id,data)|{
                                input_tx.try_send(SocketInput{id,data,cfg}).map_err(|_|err(StatusCode::TOO_MANY_REQUESTS,"Desktop input queue is full"))
                            });
                            if let Err(error)=result
                                && send_socket(&mut socket,Message::Text(input_ack(id,Err(error)).to_string().into())).await.is_err(){break}
                        },
                        _=>{
                            let mut cfg=config_tx.borrow().clone();
                             let old_session=cfg.session_id;
                             let old_source=cfg.source.clone();
                             cfg.update(&v);
                             if cfg.session_id!=old_session || cfg.source!=old_source{break}
                            remember(&state,&key,&cfg);config_tx.send_replace(cfg);
                        }
                    }
                },
                Some(Ok(Message::Ping(p)))=>if send_socket(&mut socket,Message::Pong(p)).await.is_err(){break},
                Some(Ok(Message::Close(_)))|Some(Err(_))|None=>break,_=>{}
            }
        }
    }
    // Closing acknowledgements stops the worker after its current native call;
    // queued input is discarded and accepted button presses are released.
    drop(ack_rx);
    drop(input_tx);
}

async fn proxy_socket(
    mut socket: WebSocket,
    state: Arc<RemoteState>,
    key: String,
    sid: u32,
    cfg: CaptureConfig,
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
    let max_message_size = if input_only {
        64 * 1024
    } else {
        MAX_CAPTURE_PIXELS as usize
    };
    let ws_config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(max_message_size))
        .max_frame_size(Some(max_message_size))
        .write_buffer_size(128 * 1024)
        .max_write_buffer_size(128 * 1024);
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
    let mut current = cfg;
    loop {
        tokio::select! {
            incoming=socket.recv()=>match incoming {
                Some(Ok(Message::Text(t)))=>{
                    if let Ok(v)=serde_json::from_str::<Value>(&t){
                        if input_only && v["type"].as_str()!=Some("input") { continue; }
                        if v["type"].as_str()==Some("input") {
                            let result=socket_input(&v,&current).and_then(|_|{
                                if capture_config(&state).allow_input { Ok(()) }
                                else { Err(err(StatusCode::FORBIDDEN,"Remote input is disabled in remote_desktop.allow_input")) }
                            });
                            if let Err(error)=result {
                                if send_socket(&mut socket,Message::Text(input_ack(v["id"].as_u64().unwrap_or(0),Err(error)).to_string().into())).await.is_err(){break}
                                continue;
                            }
                        } else if v["type"].as_str()!=Some("frame_ack") {
                            current.update(&v);
                            if current.session_id!=Some(sid){break}
                            remember(&state,&key,&current);
                        }
                    }
                    if !matches!(tokio::time::timeout(Duration::from_secs(5),upstream.send(T::Text(t.as_str().into()))).await,Ok(Ok(()))){break}
                },
                Some(Ok(Message::Ping(p)))=>{if send_socket(&mut socket,Message::Pong(p)).await.is_err(){break}},
                Some(Ok(Message::Close(_)))|Some(Err(_))|None=>break,_=>{}
            },
            incoming=upstream.next()=>match incoming {
                Some(Ok(T::Binary(b)))=>if send_socket(&mut socket,Message::Binary(b)).await.is_err(){break},
                Some(Ok(T::Text(t)))=>if send_socket(&mut socket,Message::Text(t.as_str().into())).await.is_err(){break},
                Some(Ok(T::Ping(p)))=>{if !matches!(tokio::time::timeout(Duration::from_secs(5),upstream.send(T::Pong(p))).await,Ok(Ok(()))){break}},
                Some(Ok(T::Close(_)))|Some(Err(_))|None=>break,_=>{}
            }
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), upstream.close(None)).await;
}
fn capture_loop(
    mut config: watch::Receiver<CaptureConfig>,
    tx: mpsc::Sender<Result<DesktopFrame, (&'static str, String)>>,
    window: usize,
) {
    let capture_credits = Arc::new(Semaphore::new(window));
    let mut capturer = None;
    let mut current = None;
    let mut previous = Vec::new();
    let mut last_full = Instant::now();
    let mut last_size = (0, 0);
    let mut native_encoder: Option<NativeEncoder> = None;
    let sequence = 0u64;
    let mut stream_id = 0u64;
    let started = Instant::now();
    loop {
        if STOPPING.load(Ordering::Acquire) || tx.is_closed() || config.has_changed().is_err() {
            break;
        }
        let cfg = config.borrow_and_update().clone();
        // Fast mode: encode/decode at maximum speed. Override fps to the
        // configured cap, lower quality, and force the fastest preset so
        // remote desktop stays smooth on weak links.
        let (fps, quality, _preset) = if cfg.fast_mode {
            (120, 30, "ultrafast".to_string())
        } else {
            (cfg.fps, cfg.quality, cfg.preset.clone())
        };
        let identity = ((cfg.source.clone(), cfg.monitor, cfg.scale.to_bits(), cfg.resolution), fps, quality, cfg.codec.clone(), cfg.encoder.clone(), cfg.preset.clone(), cfg.fast_mode);
        if current.as_ref() != Some(&identity) {
            if current.as_ref().is_none_or(|old| old.0 != identity.0) { capturer = None; }
            previous.clear();
            native_encoder = None;
            stream_id += 1;
            current = Some(identity);
        }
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
        let cap = capturer.as_mut().unwrap();
        // Wait on the ACK instead of polling. Capture only after the wakeup,
        // so the next frame reflects the current desktop even after a stall.
        let credit = match capture_credits.clone().try_acquire_owned() {
            Ok(credit) => credit,
            Err(_) => {
                let ready = tokio::runtime::Handle::current().block_on(async {
                    tokio::select! {
                        biased;
                        _ = tx.closed() => None,
                        _ = config.changed() => None,
                        permit = capture_credits.clone().acquire_owned() => permit.ok(),
                    }
                });
                let Some(credit) = ready else { continue; };
                credit
            }
        };
        let tick = Instant::now();
        let (pixels, width, height) = match cap.frame() {
            Ok(f) => f,
            Err(e) => {
                let _ = blocking_send(&tx, Err(("capture_error", e)));
                break;
            }
        };
        let mut force = previous.len() != pixels.len()
            || last_size != (width, height)
            || last_full.elapsed() >= Duration::from_secs(10);
        if let Some(mut rect) = damage_rect(pixels, &previous, width, height, force) {
            let mut fallback = None;
            let mut format = None;
            let packet = if cfg.codec == "native" {
                // Native pure-Rust codec: send raw BGRA frame with 16-byte header.
                let encoder = match native_encoder.take() {
                    Some(enc) => enc,
                    None => match NativeEncoder::new(width, height) {
                        Ok(e) => e,
                        Err(e) => {
                            let _ = blocking_send(&tx, Err(("encoder_error", e)));
                            break;
                        }
                    },
                };
                match encoder.encode(pixels, stream_id, sequence, started.elapsed().as_micros().min(9_007_199_254_740_991) as u64) {
                    Ok(encoded) => {
                        format = Some(encoded.format);
                        native_encoder = Some(encoder);
                        encoded.packet
                    }
                    Err(e) => {
                        native_encoder = None;
                        fallback = Some(e);
                        force = true;
                        rect = Rect { x: 0, y: 0, width, height };
                        Vec::new()
                    }
                }
            } else {
                // JPEG built-in path (now native raw BGRA)
                match encode_rect_native(pixels, width, height, rect) {
                    Ok(packet) => {
                        format = Some(json!("native"));
                        packet
                    }
                    Err(e) => {
                        fallback = Some(e.to_string());
                        force = true;
                        rect = Rect { x: 0, y: 0, width, height };
                        Vec::new()
                    }
                }
            };
            if packet.is_empty() {
                // Encoder failed, skip this frame but keep going.
                continue;
            }
            let size = (last_size != (width, height)).then_some((width, height));
            if tx.try_send(Ok(DesktopFrame { packet, size, credit, format, fallback })).is_err() { break; }
            last_size = (width, height);
            if force {
                previous.clear();
                previous.extend_from_slice(pixels);
                last_full = Instant::now();
            } else {
                for y in rect.y..rect.y + rect.height {
                    let start = ((y * width + rect.x) * 4) as usize;
                    let end = start + rect.width as usize * 4;
                    previous[start..end].copy_from_slice(&pixels[start..end]);
                }
            }
        }
        if let Some(wait) = Duration::from_secs_f64(1. / fps as f64).checked_sub(tick.elapsed())
        {
            std::thread::sleep(wait)
        }
    }
}
/// Native pure-Rust codec: send raw BGRA frame with 16-byte header.
/// No external multimedia dependencies — pure Rust frame encoding.
fn encode_rect_native(
    pixels: &[u8],
    width: u32,
    _height: u32,
    rect: Rect,
) -> Result<Vec<u8>, String> {
    if rect.width == 0
        || rect.height == 0
        || rect.width > u16::MAX as u32
        || rect.height > u16::MAX as u32
        || rect.width as u64 * rect.height as u64 > MAX_CAPTURE_PIXELS
        || rect.x.checked_add(rect.width).is_none_or(|n| n > width)
        || rect.y.checked_add(rect.height).is_none_or(|n| n as usize > pixels.len() / (width as usize * 4))
    {
        return Err("Invalid desktop damage rectangle".into());
    }
    let start = rect.y as usize * width as usize * 4 + rect.x as usize * 4;
    let row_len = rect.width as usize * 4;
    let mut out = Vec::with_capacity(16 + rect.height as usize * row_len);
    for n in [rect.x, rect.y, rect.width, rect.height] {
        out.extend_from_slice(&(n as i32).to_le_bytes());
    }
    for y in 0..rect.height {
        let row_start = start + y as usize * width as usize * 4;
        out.extend_from_slice(&pixels[row_start..row_start + row_len]);
    }
    Ok(out)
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
fn damage_rect(
    current: &[u8],
    previous: &[u8],
    width: u32,
    height: u32,
    full: bool,
) -> Option<Rect> {
    if width == 0
        || height == 0
        || width as u64 * height as u64 > MAX_CAPTURE_PIXELS
        || current.len() as u64 != width as u64 * height as u64 * 4
    {
        return None;
    }
    if full || current.len() != previous.len() {
        return Some(Rect {
            x: 0,
            y: 0,
            width,
            height,
        });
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
        let mut row = current[start..end].as_chunks::<4>().0.iter()
            .zip(previous[start..end].as_chunks::<4>().0);
        let Some(left) = row.position(|(a,b)| a[..3] != b[..3]) else { continue; };
        let right = row.rposition(|(a,b)| a[..3] != b[..3]).map_or(left, |i| left + 1 + i);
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
    let permit = state.captures.clone().try_acquire_owned().map_err(|_| {
        err(
            StatusCode::TOO_MANY_REQUESTS,
            CAPTURE_BUSY,
        )
    })?;
    let mut cfg = request_selection(&state, &headers, &query);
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
        let bytes = bounded_body(r, MAX_CAPTURE_PIXELS as usize).await?;
        return Ok((status, [("Content-Type", "image/jpeg")], bytes).into_response());
    }
    local_screenshot(cfg, Some(permit)).await
}
async fn local_screenshot(
    cfg: CaptureConfig,
    permit: Option<OwnedSemaphorePermit>,
) -> Result<Response, ApiError> {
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
        let (pixels, width, height) = c.frame()?;
        encode_rect_native(pixels, width, height, Rect { x: 0, y: 0, width, height })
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
fn validate_action(v: &Value) -> Result<(), ApiError> {
    if !v.is_object() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "Input action must be a JSON object",
        ));
    }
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
    headers: HeaderMap,
    Json(mut data): Json<Value>,
) -> Result<Response, ApiError> {
    validate_action(&data)?;
    let mut cfg = selection(&state.remote, &headers);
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
    data["monitor"] = json!(cfg.monitor);
    data["input_backend"] = json!(cfg.backend);
    data["allow_input"] = json!(true);
    if let Some(sid) = cfg
        .session_id
        .filter(|s| *s != crate::windows_agent::own_session_id())
    {
        return proxy_json(
            &state.remote,
            sid,
            reqwest::Method::POST,
            "/action",
            Some(data),
        )
        .await;
    }
    execute_desktop_input(state.remote, cfg, data, false).await?;
    Ok(Json(json!({"status":"ok"})).into_response())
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
    let permit = state
        .desktop_operations
        .clone()
        .try_acquire_owned()
        .map_err(|_| {
            err(
                StatusCode::TOO_MANY_REQUESTS,
                "Desktop input and clipboard are busy",
            )
        })?;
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
    Ok(Json(json!({
        "backend": c.backend,
        "fps": c.fps,
        "quality": c.quality,
        "scale": c.scale,
        "allow_input": c.allow_input
    })))
}

async fn update_rdp_settings(
    State(state): State<AppState>,
    Json(value): Json<Value>,
) -> Result<Json<Value>, ApiError> {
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
        if let Some(value) = value.get(name).and_then(Value::as_str) {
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
    if let Some(flag) = value.get("allow_input").and_then(Value::as_bool) {
        cfg.remote_desktop.allow_input = flag;
    }
    cfg.remote_desktop
        .validate()
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    // The server settings API writes the same JSON file. Merge only this
    // section under the shared config lock so neither update loses the other.
    config::update(&state.root, |persisted| {
        persisted.remote_desktop = cfg.remote_desktop.clone();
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
        *current = cfg.remote_desktop.clone();
    }
    Ok(Json(
        json!({"status":"ok","backend":cfg.remote_desktop.backend,"fps":cfg.remote_desktop.fps,"quality":cfg.remote_desktop.quality,"scale":cfg.remote_desktop.scale,"allow_input":cfg.remote_desktop.allow_input}),
    ))
}

async fn rdp_capabilities(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let mut cfg = request_selection(&state.remote, &headers, &query);
    resolve_selection(&state.remote, &mut cfg).await?;
    let video = json!({"available": true, "encoders": [{"codec": "native", "encoder": "builtin", "codec_string": "rgba8", "hardware": false, "device": "cpu", "presets": ["auto"], "default_preset": "auto", "video_protocol": 1}]});
    #[cfg(not(windows))]
    let sources = state.remote.discovery.sources(&state.remote.desktop_environment, false).await.map_err(desktop_error)?;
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
        value["codecs"] = json!([{"codec":"native","encoder":"builtin","codec_string":"rgba8","hardware":false,"device":"cpu","presets":["auto"],"default_preset":"auto","video_protocol":1}]);
        value["h264"] = video;
        value["video_protocol"] = json!(1);
        value["video_framing"] = json!({"header_bytes":16,"rectangle":"four signed int32 little-endian x,y,width,height","codec":"native","encoder":"builtin","preset":"auto","metadata":"desktop_format immediately precedes its binary frame","timestamp_unit":"microseconds"});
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
        Ok(text) => Json(json!({"text":text,"available":true})).into_response(),
        Err(error) => Json(json!({"text":"","available":false,"error":error})).into_response(),
    }
}
async fn clipboard_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let mut cfg = request_selection(&state.remote, &headers, &query);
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
    Json(data): Json<Value>,
) -> Result<Response, ApiError> {
    let mut cfg = selection(&state.remote, &headers);
    cfg.update(&data);
    resolve_selection(&state.remote, &mut cfg).await?;
    if let Some(sid) = cfg
        .session_id
        .filter(|s| *s != crate::windows_agent::own_session_id())
    {
        return proxy_json(
            &state.remote,
            sid,
            reqwest::Method::POST,
            "/clipboard",
            Some(data),
        )
        .await;
    }
    let permit = desktop_operation(&state.remote)?;
    #[cfg(not(windows))]
    {
        let text = clipboard_text(&data)?;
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
    local_clipboard_set(data, permit).await
}
fn clipboard_text(data: &Value) -> Result<String, ApiError> {
    let text = data["text"]
        .as_str()
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "text must be a string"))?;
    if text.len() > 4 * 1024 * 1024 {
        return Err(err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Clipboard text exceeds 4 MiB",
        ));
    }
    Ok(text.to_owned())
}
async fn local_clipboard_set(
    data: Value,
    permit: OwnedSemaphorePermit,
) -> Result<Response, ApiError> {
    let text = clipboard_text(&data)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        platform::clipboard_set(&text)
    })
    .await
    .map_err(|e| desktop_error(e.to_string()))?
    .map_err(desktop_error)?;
    Ok(Json(json!({"status":"ok"})).into_response())
}
async fn audio(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let permit = state
        .remote
        .audio_streams
        .clone()
        .try_acquire_owned()
        .map_err(|_| {
            err(
                StatusCode::TOO_MANY_REQUESTS,
                "Maximum two audio streams at once",
            )
        })?;
    if let Some(sid) = selection(&state.remote, &headers)
        .session_id
        .filter(|s| *s != crate::windows_agent::own_session_id())
    {
        let (port, token) = agent(&state.remote, sid).await?;
        let resp = state
            .remote
            .stream_client
            .get(format!("http://127.0.0.1:{port}/audio"))
            .header("X-Winmng-Agent-Token", token)
            .send()
            .await
            .map_err(|e| desktop_error(e.to_string()))?;
        let status = resp.status();
        return Ok((
            status,
            [("Content-Type", "audio/raw"), ("X-Accel-Buffering", "no")],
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
            get(agent_clipboard_get).post(agent_clipboard_set),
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
    let permit = state.captures.clone().try_acquire_owned().map_err(|_| {
        err(
            StatusCode::TOO_MANY_REQUESTS,
            CAPTURE_BUSY,
        )
    })?;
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
    Json(data): Json<Value>,
) -> Result<Response, ApiError> {
    local_clipboard_set(data, desktop_operation(&state)?).await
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
        pub fn new(index: usize, scale: f64, resolution: Option<(u32, u32)>) -> Result<Self, String> {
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
        if v["type"].as_str() == Some("touch") && v["button"].as_str().unwrap_or("left") == "left" {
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
        let (down, up) = match v["button"].as_str().unwrap_or("left") {
            "left" => (2, 4),
            "right" => (8, 16),
            "middle" => (32, 64),
            _ => return Err("Unsupported mouse button".into()),
        };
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
            let len = (GlobalSize(h) / 2).min(2 * 1024 * 1024);
            let p = GlobalLock(h) as *const u16;
            if p.is_null() {
                return Err(winerror("GlobalLock"));
            }
            let slice = std::slice::from_raw_parts(p, len);
            let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
            let text = String::from_utf16_lossy(&slice[..end]);
            GlobalUnlock(h);
            Ok(text)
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

    #[test]
    fn encode_rect_native_round_trip() {
        let width = 4u32;
        let height = 2u32;
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
        for y in 0..height {
            for x in 0..width {
                pixels.push((x * 4) as u8);
                pixels.push((y * 4) as u8);
                pixels.push(128);
                pixels.push(255);
            }
        }
        let encoded = encode_rect_native(&pixels, width, height, Rect { x: 0, y: 0, width, height }).unwrap();
        // Header: x=0,y=0,w=4,h=2 (4 i32 = 16 bytes)
        assert_eq!(&encoded[0..4], &[0u8, 0, 0, 0]);
        assert_eq!(&encoded[4..8], &[0u8, 0, 0, 0]);
        assert_eq!(&encoded[8..12], &[4u8, 0, 0, 0]);
        assert_eq!(&encoded[12..16], &[2u8, 0, 0, 0]);
        // Payload equals original pixels
        assert_eq!(&encoded[16..], &pixels);
    }

    #[test]
    fn encode_rect_native_rejects_invalid_rect() {
        let pixels = [0u8; 4 * 4 * 4];
        // Zero width
        assert!(encode_rect_native(&pixels, 4, 4, Rect { x: 0, y: 0, width: 0, height: 4 }).is_err());
        // Zero height
        assert!(encode_rect_native(&pixels, 4, 4, Rect { x: 0, y: 0, width: 4, height: 0 }).is_err());
        // Rectangle outside bounds
        assert!(encode_rect_native(&pixels, 4, 4, Rect { x: 5, y: 0, width: 1, height: 1 }).is_err());
    }

    #[test]
    fn capture_config_defaults() {
        let c = CaptureConfig::default();
        assert_eq!(c.codec, "jpeg");
        assert_eq!(c.encoder, "auto");
        assert_eq!(c.preset, "auto");
        assert!(!c.fast_mode);
        assert_eq!(c.fps, 25);
        assert_eq!(c.quality, 70);
    }
}
