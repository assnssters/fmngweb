//! Async HTTP/WebSocket forwarding. Protocol v1 remains compatible with the
//! original relay; two Rust peers negotiate bounded, chunked HTTP transport.
use axum::{
    Extension, Router,
    body::{Body, Bytes},
    extract::{
        ConnectInfo, DefaultBodyLimit, FromRequest, OriginalUri, Path, Query, State,
        WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, HeaderName, HeaderValue, Request, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{any, get},
};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use futures_util::{SinkExt, StreamExt, stream};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    io::{self, Read},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path as FsPath, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::{
    sync::{Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore, mpsc, oneshot},
    task::JoinSet,
};
#[cfg(test)]
use tokio_tungstenite::connect_async;
use tokio_tungstenite::{
    Connector, connect_async_tls_with_config, connect_async_with_config,
    tungstenite::{Message as ClientMessage, client::IntoClientRequest, protocol::WebSocketConfig},
};

const CHUNK: usize = 48 * 1024;
const V1_LIMIT: usize = 16 * 1024 * 1024;
// Desktop advertises complete WebSocket packets up to 24 MiB. Keep this
// independent from the legacy HTTP body limit, including on the JSON fallback.
const WS_PAYLOAD_LIMIT: usize = 24 * 1024 * 1024;
// Base64 expands a maximum-size binary packet to 32 MiB before its JSON fields.
// WMB1's bounded tunnel header also fits without allocating this limit up front.
const WS_WIRE_LIMIT: usize = WS_PAYLOAD_LIMIT / 3 * 4 + 1024;
const HTML_LIMIT: usize = 4 * 1024 * 1024;
const MAX_PENDING: usize = 32;
const MAX_LEGACY_PENDING: usize = 2;
const MAX_TUNNELS: usize = 32;
// Allow a bounded burst across a high-latency link, not one RTT per message.
// One large message may cross the byte budget; no more is read until ACKed.
const WS_FORWARD_WINDOW: usize = 8;
const WS_FORWARD_BYTES: usize = 512 * 1024;
const WS_WRITE_BUFFER: usize = 256 * 1024;
// A legal single frame may exceed the burst budget. Tungstenite counts that
// frame against this ceiling before flushing, even when the socket is writable.
const WS_MAX_WRITE_BUFFER: usize = WS_WRITE_BUFFER + WS_WIRE_LIMIT + 14;
const MAX_CLIENTS: usize = 2048;
/// A small separate pool for upgrades that have not supplied a valid hello.
const MAX_AWAITING_HELLO: usize = 8;
/// Includes registered sockets and validated hellos waiting for their stagger.
const MAX_CONTROL_CONNECTIONS: usize = MAX_CLIENTS + MAX_AWAITING_HELLO;
/// New IDs stop here; older state files are never truncated to this limit.
const MAX_RETAINED_CLIENTS: usize = MAX_CLIENTS * 4;
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// Bound JSON parsing before registration, without shrinking video WS limits.
/// Allow escaped 4096-byte registration tokens plus legacy metadata headroom.
/// Tungstenite can still buffer one WS_WIRE_LIMIT frame before this check.
const HELLO_JSON_LIMIT: usize = 64 * 1024;
const IDLE: Duration = Duration::from_secs(40);
/// Offline clients are removed once their last heartbeat is this old.
const OFFLINE_RETENTION: Duration = Duration::from_secs(18 * 24 * 60 * 60);
/// Stagger new registrations so a relay full of machines does not answer
/// every client's first probe in the same instant.
const REGISTER_STAGGER: Duration = Duration::from_millis(300);
/// Upper bound for the staggered registration wait (2048 clients × 300 ms).
const REGISTER_STAGGER_MAX: Duration = Duration::from_secs(10 * 60);
/// The relay UI polls the live list at this interval (10-15 s requested).
const PAGE_REFRESH_MS: u64 = 12_000;
/// Each machine's liveness probe is spaced this far apart on the page.
const PAGE_STAGGER_MS: u64 = 300;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const ADMIN_COOKIE: &str = "svtwinmng_admin";
const ADMIN_LOGIN_BODY_LIMIT: usize = 32 * 1024;
const ADMIN_SETTINGS_BODY_LIMIT: usize = 16 * 1024;
/// The control stream carries JSON commands and negotiated raw WS payloads.
/// Keeping frames binary avoids a base64 allocation and ~33% wire overhead
/// for every desktop frame while older peers continue to use JSON.
#[derive(Clone)]
struct Wire(mpsc::Sender<Message>);
impl Wire {
    fn channel(capacity: usize) -> (Self, mpsc::Receiver<Message>) {
        let (tx, rx) = mpsc::channel(capacity);
        (Self(tx), rx)
    }

    async fn send(&self, value: Value) -> Result<(), String> {
        self.send_message(Message::Text(value.to_string().into()))
            .await
    }

    async fn send_message(&self, message: Message) -> Result<(), String> {
        tokio::time::timeout(REQUEST_TIMEOUT, self.0.send(message))
            .await
            .map_err(|_| "Forwarding queue timeout".to_owned())?
            .map_err(|_| "Forward client disconnected".to_owned())
    }

    fn try_send(&self, value: Value) -> Result<(), ()> {
        self.0
            .try_send(Message::Text(value.to_string().into()))
            .map_err(|_| ())
    }
}
type ByteTx = mpsc::Sender<Result<Bytes, io::Error>>;
type ByteRx = mpsc::Receiver<Result<Bytes, io::Error>>;

/// Spawned socket writers must stop when their parent connection is cancelled.
struct AbortOnDrop(tokio::task::AbortHandle);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}
fn websocket_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(256 * 1024)
        .write_buffer_size(WS_WRITE_BUFFER)
        .max_write_buffer_size(WS_MAX_WRITE_BUFFER)
        .max_message_size(Some(WS_WIRE_LIMIT))
        .max_frame_size(Some(WS_WIRE_LIMIT))
}
fn local_endpoint(mut address: SocketAddr) -> SocketAddr {
    if address.ip().is_unspecified() {
        address.set_ip(if address.is_ipv6() {
            IpAddr::V6(Ipv6Addr::LOCALHOST)
        } else {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        });
    }
    address
}
fn header_text(value: &HeaderValue) -> Option<&str> {
    // HeaderValue::to_str rejects bytes >=128, including valid Vietnamese UTF-8.
    std::str::from_utf8(value.as_bytes()).ok()
}

/// Peer address of the current request, supplied by the listener per connection.
type Peer = Extension<ConnectInfo<SocketAddr>>;

/// Format an address for a URL, bracketing IPv6 literals.
fn host_text(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => format!("[{v6}]"),
    }
}

/// The address a peer claims to have reached us through. Forwarded headers
/// are only meaningful when the direct peer is a local proxy, so a remote
/// client cannot spoof its observed address.
fn forwarded_ip(headers: &HeaderMap, peer: Option<SocketAddr>) -> Option<IpAddr> {
    if !peer.is_some_and(|peer| peer.ip().is_loopback()) {
        return None;
    }
    let forwarded = headers
        .get("x-forwarded-for")
        .and_then(header_text)
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .and_then(|value| value.parse().ok());
    forwarded.or_else(|| {
        headers
            .get("x-real-ip")
            .and_then(header_text)
            .map(str::trim)
            .and_then(|value| value.parse().ok())
    })
}

/// The best address to show for a connection: the forwarded client address
/// behind a local proxy, otherwise the TCP peer itself.
fn observed_ip(headers: &HeaderMap, peer: Option<SocketAddr>) -> Option<IpAddr> {
    forwarded_ip(headers, peer).or_else(|| peer.map(|peer| peer.ip()))
}

/// Non-loopback, non-link-local interface addresses, most useful first.
fn local_interface_ips() -> Vec<IpAddr> {
    let networks = sysinfo::Networks::new_with_refreshed_list();
    let mut ips: Vec<IpAddr> = networks
        .values()
        .flat_map(|data| data.ip_networks().iter().map(|network| network.addr))
        .filter(|ip| match ip {
            IpAddr::V4(v4) => !v4.is_loopback() && !v4.is_link_local() && !v4.is_unspecified(),
            IpAddr::V6(v6) => {
                !v6.is_loopback() && !v6.is_unspecified() && (v6.segments()[0] & 0xffc0) != 0xfe80
            }
        })
        .collect();
    // Prefer private LAN addresses: a machine is usually reached over them.
    ips.sort_by_key(|ip| match ip {
        IpAddr::V4(v4) => (0, u32::from(*v4)),
        IpAddr::V6(v6) => (1, u32::from(v6.segments()[0]) << 16),
    });
    ips.dedup();
    ips
}

/// Query a public-IP service with a short timeout. Only plain IP text is
/// accepted, so a hostile or broken service cannot inject markup or a URL.
async fn lookup_public_ip(client: &reqwest::Client, url: &str) -> Option<String> {
    let response = tokio::time::timeout(Duration::from_secs(3), client.get(url).send())
        .await
        .ok()?
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let text = tokio::time::timeout(Duration::from_secs(2), response.text())
        .await
        .ok()?
        .ok()?;
    text.trim().parse::<IpAddr>().ok().map(|ip| ip.to_string())
}

const PUBLIC_IP_SOURCES: [&str; 2] = ["https://api.ipify.org", "https://ifconfig.me/ip"];
/// Public lookups are cached this long; a failure is cached briefly too so an
/// offline relay does not retry on every page poll.
const PUBLIC_IP_TTL: Duration = Duration::from_secs(5 * 60);
const PUBLIC_IP_FAILURE_TTL: Duration = Duration::from_secs(30);

impl Relay {
    async fn public_ip(&self) -> Option<String> {
        fn cached(cell: &Mutex<Option<(Instant, Option<String>)>>) -> Option<Option<String>> {
            let slot = cell.lock().unwrap();
            let (at, value) = slot.as_ref()?;
            let ttl = if value.is_some() {
                PUBLIC_IP_TTL
            } else {
                PUBLIC_IP_FAILURE_TTL
            };
            (at.elapsed() < ttl).then(|| value.clone())
        }
        if let Some(value) = cached(&self.public_ip) {
            return value;
        }
        // One lookup at a time: concurrent pollers wait for the same result
        // instead of each starting their own outbound request.
        static LOOKUP: AsyncMutex<()> = AsyncMutex::const_new(());
        let _guard = LOOKUP.lock().await;
        if let Some(value) = cached(&self.public_ip) {
            return value;
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(4))
            .build()
            .ok();
        let mut value = None;
        if let Some(client) = client {
            for url in PUBLIC_IP_SOURCES {
                if let Some(ip) = lookup_public_ip(&client, url).await {
                    value = Some(ip);
                    break;
                }
            }
        }
        *self.public_ip.lock().unwrap() = Some((Instant::now(), value.clone()));
        value
    }

    /// Everything the UI needs to describe where a manager should connect.
    /// Public lookups are cached, so this stays cheap under the 12 s poll.
    async fn address_info(&self, headers: &HeaderMap, peer: Option<SocketAddr>) -> Value {
        let port = self.listen_port.get().copied().unwrap_or(0);
        let observed = forwarded_ip(headers, peer).map(|ip| ip.to_string());
        let local = local_interface_ips()
            .into_iter()
            .map(host_text)
            .collect::<Vec<_>>();
        let public = self.public_ip().await;
        let primary = observed
            .clone()
            .or_else(|| public.clone())
            .or_else(|| local.first().cloned());
        let command_addr = primary
            .as_ref()
            .map(|ip| format!("{ip}:{port}"))
            .unwrap_or_else(|| format!("127.0.0.1:{port}"));
        // The start page only needs the address a manager should use; the
        // interface list and public IP stay in the admin panel.
        json!({
            "address": primary,
            "port": port,
            "command_addr": command_addr,
            "detected": observed.is_some() || public.is_some(),
        })
    }

    /// Full address details (interface list, public and observed IP) for the
    /// sign-in-protected admin page.
    async fn address_details(&self, headers: &HeaderMap, peer: Option<SocketAddr>) -> Value {
        let port = self.listen_port.get().copied().unwrap_or(0);
        let scheme = if self.https { "https" } else { "http" };
        let observed = forwarded_ip(headers, peer).map(|ip| ip.to_string());
        let local = local_interface_ips()
            .into_iter()
            .map(host_text)
            .collect::<Vec<_>>();
        let public = self.public_ip().await;
        let primary = observed
            .clone()
            .or_else(|| public.clone())
            .or_else(|| local.first().cloned());
        let command_addr = primary
            .as_ref()
            .map(|ip| format!("{ip}:{port}"))
            .unwrap_or_else(|| format!("127.0.0.1:{port}"));
        json!({
            "address": primary.unwrap_or_default(),
            "port": port,
            "scheme": scheme,
            "url": format!("{scheme}://{}:{port}", local.first().map(String::as_str).unwrap_or("127.0.0.1")),
            "observed": observed,
            "public": public,
            "local": local,
            "command_addr": command_addr,
            "detected": observed.is_some() || public.is_some(),
        })
    }
}

#[derive(Clone)]
struct Live {
    generation: String,
    tx: Wire,
    last_seen: Instant,
    streaming: bool,
    binary_ws: bool,
    ws_flow_control: bool,
    ws_input_flow_control: bool,
    /// TCP peer of the control connection, as observed by the relay.
    peer_ip: Option<IpAddr>,
    /// Milliseconds from the WS upgrade to the client's `hello_ack` reply.
    connect_ms: Option<u64>,
    /// Latest heartbeat round-trip in milliseconds.
    rtt_ms: Option<u64>,
}
struct Pending {
    owner: String,
    generation: String,
    head: Option<oneshot::Sender<Value>>,
    body: ByteTx,
    error: Arc<Mutex<Option<String>>>,
    streaming: bool,
}
struct Tunnel {
    owner: String,
    generation: String,
    open: Option<oneshot::Sender<bool>>,
    tx: mpsc::Sender<Message>,
    input_ack: Option<mpsc::Sender<()>>,
}
#[derive(Default)]
struct Inner {
    records: HashMap<String, Value>,
    live: HashMap<String, Live>,
    pending: HashMap<String, Pending>,
    tunnels: HashMap<String, Tunnel>,
}

struct RelayLimits {
    controls: Arc<Semaphore>,
    awaiting_hello: Arc<Semaphore>,
    hello_timeout: Duration,
    retained_clients: usize,
}

impl Default for RelayLimits {
    fn default() -> Self {
        Self::new(
            MAX_CONTROL_CONNECTIONS,
            MAX_AWAITING_HELLO,
            HELLO_TIMEOUT,
            MAX_RETAINED_CLIENTS,
        )
    }
}

impl RelayLimits {
    fn new(
        controls: usize,
        awaiting_hello: usize,
        hello_timeout: Duration,
        retained_clients: usize,
    ) -> Self {
        Self {
            controls: Arc::new(Semaphore::new(controls)),
            awaiting_hello: Arc::new(Semaphore::new(awaiting_hello)),
            hello_timeout,
            retained_clients,
        }
    }

    fn try_admit_control(&self) -> Option<ControlAdmission> {
        let connection = self.controls.clone().try_acquire_owned().ok()?;
        // A failed second acquisition drops the first permit as well.
        let hello = self.awaiting_hello.clone().try_acquire_owned().ok()?;
        Some(ControlAdmission {
            connection: Arc::new(connection),
            hello: Some(hello),
            deadline: tokio::time::Instant::now() + self.hello_timeout,
        })
    }
}

struct ControlAdmission {
    // Also shared with the writer, so cancellation cannot release the slot
    // before the aborted writer actually drops its socket half.
    connection: Arc<OwnedSemaphorePermit>,
    hello: Option<OwnedSemaphorePermit>,
    deadline: tokio::time::Instant,
}

impl ControlAdmission {
    fn received_hello(&mut self) {
        drop(self.hello.take());
    }
}

struct Relay {
    inner: Mutex<Inner>,
    limits: RelayLimits,
    state_path: PathBuf,
    admin_root: PathBuf,
    admin_hash: Mutex<Option<String>>,
    admin_sessions: Mutex<HashMap<String, Instant>>,
    admin_attempts: crate::auth::AttemptLimiter,
    admin_crypto: Arc<Semaphore>,
    /// Optional shared secret for agent registration.  It is deliberately
    /// kept out of the persisted relay state and never echoed in responses.
    token: Option<String>,
    /// Optional access token required to use the relay's HTTP proxy and
    /// WebSocket tunnels.  When set, callers must send it as the
    /// `Winmng-Relay-Token` header or `?token=` query parameter.  End users
    /// obtain it from the administrator; machines registering as clients are
    /// not affected (they use `token` above).
    access_token: Option<String>,
    /// Admission order of registrations, used to stagger their first probe.
    register_order: Mutex<Vec<String>>,
    started: Instant,
    /// The port the HTTP listener actually bound, including port 0. Set once
    /// at startup so the admin page can describe where a manager connects.
    listen_port: std::sync::OnceLock<u16>,
    /// Whether this relay serves HTTPS, used for the manager connect URL.
    https: bool,
    /// Short-lived cache for the detected public address, so page and API
    /// requests never each trigger an outbound lookup.
    public_ip: Mutex<Option<(Instant, Option<String>)>>,
}
type Shared = Arc<Relay>;

/// Also clean up when an upgrade task is cancelled during registration/stagger,
/// rather than leaving stale live entries or forwarding slots behind.
struct ControlCleanup {
    state: Shared,
    generation: String,
    identity: Option<String>,
    ordered_id: Option<String>,
}

impl Drop for ControlCleanup {
    fn drop(&mut self) {
        let Ok(mut inner) = self.state.inner.lock() else {
            return;
        };
        if let Some(identity) = &self.identity {
            if inner
                .live
                .get(identity)
                .is_some_and(|live| live.generation == self.generation)
            {
                inner.live.remove(identity);
                if let Some(record) = inner.records.get_mut(identity) {
                    record["online"] = json!(false);
                    record["last_seen"] = json!(crate::now() as u64);
                }
            }
            inner.pending.retain(|_, pending| {
                if pending.owner == *identity && pending.generation == self.generation {
                    if let Ok(mut error) = pending.error.lock() {
                        *error = Some("Forward client disconnected".to_owned());
                    }
                    false
                } else {
                    true
                }
            });
            inner.tunnels.retain(|_, tunnel| {
                tunnel.owner != *identity || tunnel.generation != self.generation
            });
        }
        if let Some(id) = &self.ordered_id
            && inner
                .live
                .get(id)
                .is_none_or(|live| live.generation == self.generation)
            && let Ok(mut order) = self.state.register_order.lock()
        {
            order.retain(|entry| entry != id);
        }
    }
}

/// One machine as exposed by `/api/clients`. Collected under the relay lock
/// and serialized after it is released.
#[derive(serde::Serialize)]
struct ClientView {
    id: String,
    online: bool,
    last_seen: u64,
    first_seen: u64,
    hostname: String,
    os: String,
    os_version: String,
    arch: String,
    /// The machine's own reported local address.
    addr: String,
    /// The public/peer address the relay observed for the connection.
    public_addr: Option<String>,
    cpu: String,
    cpu_cores: Option<u64>,
    ram_gb: Option<f64>,
    version: String,
    /// Milliseconds from the WebSocket upgrade to `hello_ack`.
    connect_ms: Option<u64>,
    /// Latest heartbeat round trip.
    rtt_ms: Option<u64>,
    connect_url: String,
}

/// Relay-level counters shared by `/api/stats` and the address block.
struct RelayCounters {
    total: usize,
    online: usize,
    uptime: u64,
}

struct PendingGuard {
    state: Shared,
    id: String,
    wire: Wire,
    upload: Option<tokio::task::AbortHandle>,
}
impl Drop for PendingGuard {
    fn drop(&mut self) {
        self.state.inner.lock().unwrap().pending.remove(&self.id);
        if let Some(upload) = self.upload.take() {
            upload.abort();
        }
        let _ = self
            .wire
            .try_send(json!({"type":"http_cancel","req_id":self.id}));
    }
}
fn response_body(rx: ByteRx, guard: PendingGuard, error: Arc<Mutex<Option<String>>>) -> Body {
    Body::from_stream(stream::unfold(
        (rx, guard, error),
        |(mut rx, guard, error)| async move {
            match tokio::time::timeout(Duration::from_secs(120), rx.recv()).await {
                Ok(Some(bytes)) => Some((bytes, (rx, guard, error))),
                Ok(None) => {
                    let failure = error.lock().unwrap().take();
                    failure.map(|message| (Err(io::Error::other(message)), (rx, guard, error)))
                }
                Err(_) => {
                    rx.close();
                    Some((
                        Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "Forwarded response stalled",
                        )),
                        (rx, guard, error),
                    ))
                }
            }
        },
    ))
}

fn text_field<'a>(v: &'a Value, k: &'a str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}
fn bounded_text(value: &Value, key: &str, limit: usize) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(limit)
        .collect()
}
fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn valid_client_id(id: &str) -> bool {
    (8..=128).contains(&id.len()) && valid_id(id)
}
#[allow(dead_code)]
fn configured_token() -> Option<String> {
    std::env::var("WINMNG_RELAY_TOKEN")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty() && value.len() <= 4096)
}
fn token_matches(expected: Option<&str>, received: &str) -> bool {
    let Some(expected) = expected else {
        // An unset token preserves the v1 protocol for existing deployments.
        return true;
    };
    expected.as_bytes().ct_eq(received.as_bytes()).into()
}
fn proxy_error(code: StatusCode, message: impl ToString) -> Response {
    let body = serde_json::json!({"error": message.to_string(), "code": code.as_u16()}).to_string();
    (code, [("content-type", "application/json")], body).into_response()
}
fn channel_body(rx: ByteRx) -> Body {
    Body::from_stream(stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|b| (b, rx))
    }))
}
fn headers_value(headers: &HeaderMap) -> Value {
    Value::Array(
        headers
            .iter()
            .filter_map(|(k, v)| header_text(v).map(|v| json!([k.as_str(), v])))
            .collect(),
    )
}
fn header_pairs(value: &Value) -> Vec<(String, String)> {
    match value {
        Value::Object(map) => map
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_owned())))
            .collect(),
        Value::Array(items) => items
            .iter()
            .filter_map(|p| {
                Some((
                    p.get(0)?.as_str()?.to_owned(),
                    p.get(1)?.as_str()?.to_owned(),
                ))
            })
            .collect(),
        _ => Vec::new(),
    }
}
fn hop_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "host"
            | "content-length"
            | "connection"
            | "transfer-encoding"
            | "upgrade"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
    )
}
fn relay_credential_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "winmng-relay-token"
            | "x-winmng-relay-token"
            | "winmng-relay-admin-token"
            | "x-winmng-relay-admin-token"
    )
}

fn manager_header(name: &str, value: &str, access_token: Option<&str>) -> Option<String> {
    if hop_header(name)
        || name.eq_ignore_ascii_case("accept-encoding")
        || relay_credential_header(name)
    {
        return None;
    }
    // A manager may have its own bearer/agent token. Remove Authorization only
    // when it contains this relay's configured access credential.
    if name.eq_ignore_ascii_case("authorization")
        && access_token.is_some_and(|expected| {
            value
                .strip_prefix("Bearer ")
                .is_some_and(|received| token_matches(Some(expected), received))
        })
    {
        return None;
    }
    if name.eq_ignore_ascii_case("cookie") {
        let cookies = value
            .split(';')
            .map(str::trim)
            .filter(|piece| {
                !piece.is_empty()
                    && !piece
                        .split_once('=')
                        .is_some_and(|(name, _)| name.trim().eq_ignore_ascii_case(ADMIN_COOKIE))
            })
            .collect::<Vec<_>>()
            .join("; ");
        return (!cookies.is_empty()).then_some(cookies);
    }
    if name.eq_ignore_ascii_case("referer")
        && access_token.is_some()
        && let Ok(mut referer) = url::Url::parse(value)
    {
        let query = manager_query(referer.query(), access_token);
        if referer.query() != query.as_deref() {
            referer.set_query(query.as_deref());
            return Some(referer.to_string());
        }
    }
    Some(value.to_owned())
}

fn request_headers(headers: &HeaderMap, streaming: bool, access_token: Option<&str>) -> Value {
    let pairs: Vec<_> = headers
        .iter()
        .filter_map(|(name, value)| {
            manager_header(name.as_str(), header_text(value)?, access_token)
                .map(|value| (name.as_str().to_owned(), value))
        })
        .collect();
    if streaming {
        json!(pairs)
    } else {
        json!(pairs.into_iter().collect::<HashMap<_, _>>())
    }
}

fn manager_query(query: Option<&str>, access_token: Option<&str>) -> Option<String> {
    let query = query?;
    let Some(expected) = access_token else {
        return Some(query.to_owned());
    };
    // Preserve every unrelated parameter byte-for-byte, including manager-owned
    // `token` parameters and percent-encoded paths used by file/QEMU endpoints.
    let query = query
        .split('&')
        .filter(|part| {
            !url::form_urlencoded::parse(part.as_bytes())
                .any(|(name, value)| name == "token" && token_matches(Some(expected), &value))
        })
        .collect::<Vec<_>>()
        .join("&");
    (!query.is_empty()).then_some(query)
}

fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get("origin") else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    let Some(host) = headers.get("host").and_then(|v| v.to_str().ok()) else {
        return false;
    };
    origin == format!("http://{host}") || origin == format!("https://{host}")
}

async fn relay_response_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    // Keep explicit static cache/validator policies when a handler supplies
    // them. Relay pages, API data and errors otherwise must not be stored.
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    response
}

fn state_router(state: Shared) -> Router {
    Router::new()
        .route("/", get(home))
        .route("/settings", get(settings_page))
        .route("/admin", get(admin_page))
        .route("/static/{*path}", get(relay_static))
        .route("/api/clients", get(clients))
        .route("/api/clients/{id}", axum::routing::delete(delete_client))
        .route("/api/stats", get(stats))
        .route(
            "/api/admin/settings",
            get(admin_settings)
                .put(save_admin_settings)
                .layer(DefaultBodyLimit::max(ADMIN_SETTINGS_BODY_LIMIT)),
        )
        .route("/api/admin/log", get(admin_log))
        .route(
            "/api/admin/login",
            axum::routing::post(admin_login).layer(DefaultBodyLimit::max(ADMIN_LOGIN_BODY_LIMIT)),
        )
        .route(
            "/api/admin/logout",
            axum::routing::post(admin_logout).layer(DefaultBodyLimit::max(1024)),
        )
        .route("/winmng/ws", get(control_upgrade))
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(axum::middleware::map_response(relay_response_headers))
        // Do not impose relay cache, CSP or other content policy on managers.
        .merge(
            Router::new()
                .route("/winmng/{client_id}/web", any(proxy_http))
                .route("/winmng/{client_id}/web/", any(proxy_http))
                .route("/winmng/{client_id}/web/{*path}", any(proxy_http))
                .route("/winmng/{client_id}/wsp/ws/{*path}", get(browser_upgrade)),
        )
        .layer(DefaultBodyLimit::disable())
        .with_state(state)
}
#[allow(dead_code)]
pub async fn serve(
    host: &str,
    port: u16,
    state_path: PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    serve_with_token(host, port, state_path, configured_token()).await
}

pub async fn serve_with_token(
    host: &str,
    port: u16,
    state_path: PathBuf,
    token: Option<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    serve_with_token_tls(host, port, state_path, token, None).await
}

pub async fn serve_with_token_tls(
    host: &str,
    port: u16,
    state_path: PathBuf,
    token: Option<String>,
    tls: Option<Arc<tokio_rustls::rustls::ServerConfig>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let admin_root = state_path
        .parent()
        .unwrap_or_else(|| FsPath::new("."))
        .to_path_buf();
    serve_with_token_tls_and_root(host, port, state_path, admin_root, token, tls).await
}

pub async fn serve_with_token_tls_and_root(
    host: &str,
    port: u16,
    state_path: PathBuf,
    admin_root: PathBuf,
    token: Option<String>,
    tls: Option<Arc<tokio_rustls::rustls::ServerConfig>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let admin_hash = read_admin_hash(&admin_root)?;
    let records = match tokio::fs::read(&state_path).await {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|v| v.get("clients").cloned())
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => HashMap::new(),
        Err(e) => return Err(e.into()),
    };
    let state = Arc::new(Relay {
        inner: Mutex::new(Inner {
            records,
            ..Default::default()
        }),
        limits: RelayLimits::default(),
        state_path,
        admin_root,
        admin_hash: Mutex::new(admin_hash),
        admin_sessions: Mutex::new(HashMap::new()),
        admin_attempts: crate::auth::AttemptLimiter::default(),
        admin_crypto: Arc::new(Semaphore::new(1)),
        token,
        access_token: None,
        register_order: Mutex::new(Vec::new()),
        started: Instant::now(),
        listen_port: std::sync::OnceLock::new(),
        https: tls.is_some(),
        public_ip: Mutex::new(None),
    });
    let listener = tokio::net::TcpListener::bind((host, port)).await?;
    let listen_port = listener.local_addr()?.port();
    let _ = state.listen_port.set(listen_port);
    println!(
        "svtwinmng listening on {}://{host}:{listen_port}",
        if tls.is_some() { "https" } else { "http" },
    );
    let persist_state = state.clone();
    let saver = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(15));
        loop {
            interval.tick().await;
            prune_offline(&persist_state);
            if let Err(e) = save_state(&persist_state).await {
                crate::logging::error(format!("[Relay] state save: {e}"));
            }
        }
    });
    let saver_guard = AbortOnDrop(saver.abort_handle());
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let server = crate::transport::serve(listener, state_router(state.clone()), tls, async move {
        crate::shutdown_signal().await;
        let _ = shutdown_tx.send(());
    });
    let mut server = std::pin::pin!(std::future::IntoFuture::into_future(server));
    let result = tokio::select! {
        result=&mut server=>result,
        _=shutdown_rx=>tokio::time::timeout(Duration::from_secs(5),&mut server).await.unwrap_or(Ok(())),
    };
    saver.abort();
    let _ = saver.await;
    drop(saver_guard);
    // No client remains online once this listener stops.
    {
        let mut inner = state.inner.lock().unwrap();
        inner.live.clear();
        inner.pending.retain(|_, pending| {
            *pending.error.lock().unwrap() = Some("Relay stopped".to_owned());
            false
        });
        inner.tunnels.clear();
    }
    save_state(&state).await?;
    result?;
    Ok(())
}
async fn save_state(state: &Shared) -> io::Result<()> {
    let snapshot = {
        let mut inner = state.inner.lock().unwrap();
        remove_expired(&mut inner, crate::now() as u64);
        let online: HashMap<_, _> = inner
            .live
            .iter()
            .map(|(id, l)| (id.clone(), l.last_seen.elapsed() < IDLE))
            .collect();
        for (id, record) in &mut inner.records {
            record["online"] = json!(online.get(id).copied().unwrap_or(false));
        }
        json!({"clients": inner.records})
    };
    if let Some(parent) = state
        .state_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
    {
        tokio::fs::create_dir_all(parent).await?;
    }
    let tmp = state.state_path.with_extension("json.tmp");
    tokio::fs::write(&tmp, serde_json::to_vec(&snapshot)?).await?;
    tokio::fs::rename(tmp, &state.state_path).await
}

/// Drop offline records whose last heartbeat is older than the retention.
/// Online clients are never removed, whatever their stored timestamp says.
fn remove_expired(inner: &mut Inner, now: u64) -> usize {
    let expired: Vec<String> = inner
        .records
        .iter()
        .filter(|(id, record)| {
            let online = inner
                .live
                .get(*id)
                .is_some_and(|l| l.last_seen.elapsed() < IDLE);
            let last_seen = record["last_seen"].as_u64().unwrap_or(0);
            !online && now.saturating_sub(last_seen) >= OFFLINE_RETENTION.as_secs()
        })
        .map(|(id, _)| id.clone())
        .collect();
    for id in &expired {
        inner.records.remove(id);
    }
    expired.len()
}

/// Existing IDs remain reconnectable even when an older state file exceeds the
/// cap. Leave expiry to the existing periodic pruner, rather than scanning an
/// over-cap state file on every rejected hello. Never evict records for space.
fn may_retain_client(inner: &Inner, id: &str, cap: usize) -> bool {
    inner.records.contains_key(id) || inner.records.len() < cap
}

fn prune_offline(state: &Shared) {
    let removed = remove_expired(&mut state.inner.lock().unwrap(), crate::now() as u64);
    if removed > 0 {
        eprintln!(
            "[Relay] removed {removed} client(s) offline for {} days",
            OFFLINE_RETENTION.as_secs() / (24 * 60 * 60)
        );
    }
}

/// Remove one client record. A genuinely online client is refused so the
/// admin cannot silently delete a machine that would reappear on reconnect.
fn remove_client(state: &Shared, id: &str) -> bool {
    let mut inner = state.inner.lock().unwrap();
    if inner
        .live
        .get(id)
        .is_some_and(|l| l.last_seen.elapsed() < IDLE)
    {
        return false;
    }
    inner.records.remove(id).is_some()
}

async fn control_upgrade(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(admission) = state.limits.try_admit_control() else {
        return proxy_error(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many control connections",
        );
    };
    let peer_ip = observed_ip(&headers, Some(peer));
    ws.read_buffer_size(256 * 1024)
        .write_buffer_size(WS_WRITE_BUFFER)
        .max_write_buffer_size(WS_MAX_WRITE_BUFFER)
        .max_message_size(WS_WIRE_LIMIT)
        .max_frame_size(WS_WIRE_LIMIT)
        .on_upgrade(move |socket| control(socket, state, peer_ip, admission))
}
async fn control(
    socket: WebSocket,
    state: Shared,
    peer_ip: Option<IpAddr>,
    mut admission: ControlAdmission,
) {
    let (mut sink, mut source) = socket.split();
    let (tx, mut rx) = Wire::channel(8);
    let connection = admission.connection.clone();
    let mut writer = tokio::spawn(async move {
        let _connection = connection;
        while let Some(message) = rx.recv().await {
            if !tokio::time::timeout(REQUEST_TIMEOUT, sink.send(message))
                .await
                .is_ok_and(|r| r.is_ok())
            {
                break;
            }
        }
        let _ = sink.close().await;
    });
    let _writer_guard = AbortOnDrop(writer.abort_handle());
    let generation = crate::random_id();
    let mut cleanup = ControlCleanup {
        state: state.clone(),
        generation: generation.clone(),
        identity: None,
        ordered_id: None,
    };
    let mut identity = String::new();
    let mut heartbeat_sent: Option<Instant> = None;
    let hello_deadline = tokio::time::sleep_until(admission.deadline);
    tokio::pin!(hello_deadline);
    'connection: loop {
        if admission.hello.is_some() && tokio::time::Instant::now() >= admission.deadline {
            break;
        }
        let received = tokio::select! {
            // Deadline first: a stream of already-readable pings/unknown frames
            // cannot keep winning selection after the absolute hello timeout.
            biased;
            _=&mut hello_deadline,if admission.hello.is_some()=>break,
            _=&mut writer=>break,
            message=tokio::time::timeout(IDLE,source.next())=>message,
        };
        let message = match received {
            Ok(Some(Ok(Message::Text(t)))) => t,
            Ok(Some(Ok(Message::Binary(frame)))) => {
                if identity.is_empty() {
                    break;
                }
                relay_binary_frame(&state, &identity, &generation, frame, &tx);
                continue;
            }
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
            _ => break,
        };
        if admission.hello.is_some() && message.len() > HELLO_JSON_LIMIT {
            break;
        }
        let Ok(data) = serde_json::from_str::<Value>(&message) else {
            continue;
        };
        let kind = text_field(&data, "type");
        if kind == "hello" {
            if !identity.is_empty() {
                break;
            }
            if !token_matches(state.token.as_deref(), text_field(&data, "token")) {
                // Do not reveal whether the ID or token was the part that
                // failed. Closing the control channel also prevents an
                // unauthenticated peer from probing relay capacity.
                break;
            }
            let requested = text_field(&data, "id");
            let id = if requested.is_empty() {
                crate::client_id()
            } else {
                requested.to_owned()
            };
            if !valid_client_id(&id) {
                break;
            }
            if tokio::time::Instant::now() >= admission.deadline {
                break;
            }
            let room = {
                let inner = state.inner.lock().unwrap();
                may_retain_client(&inner, &id, state.limits.retained_clients)
            };
            if !room {
                let _ = tx.try_send(
                    json!({"type":"hello_error","error":"Relay registration capacity reached"}),
                );
                break;
            }
            if tokio::time::Instant::now() >= admission.deadline {
                break;
            }
            // The short timeout covers receipt/validation of hello, not the
            // intentional stagger of up to ten minutes. This pending control
            // still holds its global connection permit throughout that wait.
            admission.received_hello();
            cleanup.ordered_id = Some(id.clone());
            // Stagger first probes: a fresh registration waits its place in
            // line so a relay full of machines does not answer all at once.
            let delay = {
                let mut order = state.register_order.lock().unwrap();
                order.retain(|entry| entry != &id);
                order.push(id.clone());
                let position = (order.len() - 1) as u32;
                if order.len() > MAX_CLIENTS {
                    order.remove(0);
                }
                REGISTER_STAGGER
                    .saturating_mul(position)
                    .min(REGISTER_STAGGER_MAX)
            };
            if !delay.is_zero() {
                let ready = tokio::time::sleep(delay);
                tokio::pin!(ready);
                loop {
                    tokio::select! {
                        biased;
                        _=&mut ready=>break,
                        _=&mut writer=>break 'connection,
                        message=source.next()=>match message {
                            Some(Ok(Message::Ping(_) | Message::Pong(_)))=>{},
                            // Legacy agents send heartbeats while awaiting ACK.
                            Some(Ok(Message::Text(text))) if text.len() <= HELLO_JSON_LIMIT=>{},
                            _=>break 'connection,
                        },
                    }
                }
            }
            let (admitted, collision) = {
                let mut inner = state.inner.lock().unwrap();
                let occupied = inner
                    .live
                    .get(&id)
                    .is_some_and(|live| live.last_seen.elapsed() < IDLE);
                if occupied {
                    (false, true)
                } else if (inner.live.len() >= MAX_CLIENTS && !inner.live.contains_key(&id))
                    || !may_retain_client(&inner, &id, state.limits.retained_clients)
                {
                    // Recheck under the same lock as insertion: another hello
                    // may have filled the last retained slot during our stagger.
                    (false, false)
                } else {
                    inner.live.remove(&id);
                    inner.live.insert(
                        id.clone(),
                        Live {
                            generation: generation.clone(),
                            tx: tx.clone(),
                            last_seen: Instant::now(),
                            streaming: data["stream"].as_bool().unwrap_or(false),
                            binary_ws: data["binary_ws"].as_bool().unwrap_or(false),
                            ws_flow_control: data["ws_flow_control"].as_bool().unwrap_or(false),
                            ws_input_flow_control: data["ws_input_flow_control"]
                                .as_bool()
                                .unwrap_or(false),
                            peer_ip,
                            connect_ms: None,
                            rtt_ms: None,
                        },
                    );
                    let record = inner
                        .records
                        .entry(id.clone())
                        .or_insert_with(|| json!({"id":id,"first_seen":crate::now() as u64}));
                    record["last_seen"] = json!(crate::now() as u64);
                    record["online"] = json!(true);
                    let addr = text_field(&data, "addr");
                    record["meta"] = json!({
                        "port":data["port"].as_u64().filter(|p|(1..=65535).contains(p)).unwrap_or(80),
                        "addr":if addr.len()<=512{addr}else{""},
                        "hostname":bounded_text(&data,"hostname",255),
                        "os":bounded_text(&data,"os",255),
                        "os_version":bounded_text(&data,"os_version",255),
                        "arch":bounded_text(&data,"arch",64),
                        "cpu":bounded_text(&data,"cpu",255),
                        "cpu_cores":data["cpu_cores"].as_u64().filter(|v| *v <= 4096),
                        "ram_gb":data["ram_gb"].as_f64().filter(|v| v.is_finite() && (0.0..=1_048_576.0).contains(v)),
                        "version":bounded_text(&data,"version",64)
                    });
                    (true, false)
                }
            };
            if collision {
                let _ = tx
                    .send(json!({"type":"hello_error","error":"Client ID is already online"}))
                    .await;
                break;
            }
            if !admitted {
                break;
            }
            identity = id;
            cleanup.identity = Some(identity.clone());
            let ack_started = Instant::now();
            if tx
                .send(json!({"type":"hello_ack","id":identity,"stream":true,"binary_ws":true,"heartbeat_ack":true,"ws_flow_control":true,"ws_input_flow_control":true}))
                .await
                .is_err()
            {
                break;
            }
            // hello_ack is sent right after the upgrade and the registration
            // stagger, so measure from just before it to exclude the queue.
            let connect_ms = ack_started.elapsed().as_millis().min(u64::MAX as u128) as u64;
            if let Some(live) = state.inner.lock().unwrap().live.get_mut(&identity) {
                live.connect_ms = Some(connect_ms);
            }
            continue;
        }
        if identity.is_empty() {
            continue;
        }
        {
            let mut inner = state.inner.lock().unwrap();
            let Some(live) = inner.live.get_mut(&identity) else {
                break;
            };
            if live.generation != generation {
                break;
            }
            live.last_seen = Instant::now();
            if kind == "hb_ack" {
                // Round trip of the heartbeat this relay sent, kept per live
                // client so the page shows the freshest latency.
                if let Some(sent) = heartbeat_sent.take() {
                    live.rtt_ms = Some(sent.elapsed().as_millis().min(u64::MAX as u128) as u64);
                }
            }
            if kind == "hb"
                && let Some(record) = inner.records.get_mut(&identity)
            {
                record["last_seen"] = json!(crate::now() as u64);
            }
        }
        match kind {
            "hb" => {
                heartbeat_sent = Some(Instant::now());
                let _ = tx.try_send(json!({"type":"hb_ack"}));
            }
            "http_response" | "http_response_start" => {
                let id = text_field(&data, "req_id");
                let target = {
                    let mut inner = state.inner.lock().unwrap();
                    inner
                        .pending
                        .get_mut(id)
                        .filter(|p| p.owner == identity && p.generation == generation)
                        .map(|p| (p.head.take(), p.body.clone()))
                };
                if let Some((head, body)) = target {
                    if let Some(head) = head {
                        // A legacy response may contain 16 MiB base64. The HTTP
                        // waiter only needs its status/headers, never a body copy.
                        let _ =
                            head.send(json!({"status":data["status"],"headers":data["headers"]}));
                    }
                    if kind == "http_response" {
                        match B64.decode(text_field(&data, "body_b64")) {
                            Ok(bytes) if bytes.len() <= V1_LIMIT => {
                                let _ = body.send(Ok(bytes.into())).await;
                            }
                            _ => {
                                let _ = body
                                    .send(Err(io::Error::other(
                                        "Invalid or oversized legacy response",
                                    )))
                                    .await;
                            }
                        }
                        state.inner.lock().unwrap().pending.remove(id);
                    }
                }
            }
            "http_response_chunk" => {
                let id = text_field(&data, "req_id");
                let target = state
                    .inner
                    .lock()
                    .unwrap()
                    .pending
                    .get(id)
                    .filter(|p| p.owner == identity && p.generation == generation)
                    .map(|p| p.body.clone());
                if let Some(body) = target {
                    if let Ok(bytes) = B64.decode(text_field(&data, "body_b64"))
                        && bytes.len() <= CHUNK
                        && tokio::time::timeout(REQUEST_TIMEOUT, body.send(Ok(bytes.into())))
                            .await
                            .is_ok_and(|r| r.is_ok())
                    {
                        continue;
                    }
                    if let Some(pending) = state.inner.lock().unwrap().pending.remove(id) {
                        *pending.error.lock().unwrap() =
                            Some("Invalid or stalled forwarded response".to_owned());
                    }
                    let _ = tx.try_send(json!({"type":"http_cancel","req_id":id}));
                }
            }
            "http_response_end" => {
                let id = text_field(&data, "req_id");
                let mut inner = state.inner.lock().unwrap();
                if inner
                    .pending
                    .get(id)
                    .is_some_and(|p| p.owner == identity && p.generation == generation)
                    && let Some(pending) = inner.pending.remove(id)
                    && let Some(error) = data["error"].as_str()
                {
                    *pending.error.lock().unwrap() = Some(error.to_owned());
                }
            }
            "ws_input_ack" => {
                let inner = state.inner.lock().unwrap();
                if let Some(ack) = inner
                    .tunnels
                    .get(text_field(&data, "tunnel_id"))
                    .filter(|t| t.owner == identity && t.generation == generation)
                    .and_then(|t| t.input_ack.as_ref())
                {
                    let _ = ack.try_send(());
                }
            }
            "ws_open_ack" | "ws_data" | "ws_closed" => {
                let id = text_field(&data, "tunnel_id");
                let target = {
                    let mut inner = state.inner.lock().unwrap();
                    inner
                        .tunnels
                        .get_mut(id)
                        .filter(|p| p.owner == identity && p.generation == generation)
                        .map(|t| {
                            (
                                if kind == "ws_open_ack" {
                                    t.open.take()
                                } else {
                                    None
                                },
                                t.tx.clone(),
                            )
                        })
                };
                if let Some((open, out)) = target {
                    if let Some(open) = open {
                        let _ = open.send(data["ok"].as_bool().unwrap_or(false));
                    }
                    if kind == "ws_open_ack" && !data["ok"].as_bool().unwrap_or(false) {
                        state.inner.lock().unwrap().tunnels.remove(id);
                    }
                    if kind == "ws_closed" {
                        state.inner.lock().unwrap().tunnels.remove(id);
                    }
                    if kind == "ws_data"
                        && let Some(message) = decode_browser_message(&data)
                        && out.try_send(message).is_err()
                    {
                        state.inner.lock().unwrap().tunnels.remove(id);
                        let _ = tx.try_send(json!({"type":"ws_close","tunnel_id":id}));
                    }
                }
            }
            _ => {}
        }
    }
    writer.abort();
}

async fn proxy_http(
    State(state): State<Shared>,
    Path(params): Path<HashMap<String, String>>,
    OriginalUri(uri): OriginalUri,
    request: Request<Body>,
) -> Response {
    if !matches!(
        *request.method(),
        axum::http::Method::GET | axum::http::Method::HEAD | axum::http::Method::OPTIONS
    ) && !same_origin(request.headers())
    {
        return proxy_error(StatusCode::FORBIDDEN, "Cross-origin request denied");
    }
    // Yêu cầu access token khi relay bật tính năng này, ngăn kẻ tấn công biết
    // client_id có thể proxy thẳng đến máy đích mà không cần đăng nhập.
    if let Some(token) = &state.access_token {
        let provided = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer ").map(|s| s.to_string()))
            .or_else(|| {
                request.uri().query().and_then(|q| {
                    url::form_urlencoded::parse(q.as_bytes())
                        .find(|(k, _)| k == "token")
                        .map(|(_, v)| v.to_string())
                })
            });
        if provided.as_deref() != Some(token.as_str()) {
            return proxy_error(StatusCode::UNAUTHORIZED, "Relay access token required");
        }
    }
    let id = params.get("client_id").map(String::as_str).unwrap_or("");
    let live = {
        let inner = state.inner.lock().unwrap();
        if inner.pending.values().filter(|p| p.owner == id).count() >= MAX_PENDING {
            return proxy_error(StatusCode::TOO_MANY_REQUESTS, "Too many forwarded requests");
        }
        if inner.live.get(id).is_some_and(|live| !live.streaming)
            && inner
                .pending
                .values()
                .filter(|p| p.owner == id && !p.streaming)
                .count()
                >= MAX_LEGACY_PENDING
        {
            return proxy_error(
                StatusCode::TOO_MANY_REQUESTS,
                "Legacy clients are limited to two concurrent requests",
            );
        }
        inner
            .live
            .get(id)
            .filter(|l| l.last_seen.elapsed() < IDLE)
            .cloned()
    };
    let Some(live) = live else {
        return proxy_error(StatusCode::SERVICE_UNAVAILABLE, "Client offline");
    };
    let prefix = format!("/winmng/{id}/web");
    let path = uri.path().strip_prefix(&prefix).unwrap_or("/");
    let path = if path.is_empty() { "/" } else { path };
    let path = format!(
        "{path}{}",
        manager_query(uri.query(), state.access_token.as_deref())
            .map(|query| format!("?{query}"))
            .unwrap_or_default()
    );
    let req_id = crate::random_id();
    let (head_tx, head_rx) = oneshot::channel();
    let (body_tx, body_rx) = mpsc::channel(8);
    let terminal_error = Arc::new(Mutex::new(None));
    {
        let mut inner = state.inner.lock().unwrap();
        if inner.pending.values().filter(|p| p.owner == id).count() >= MAX_PENDING {
            return proxy_error(StatusCode::TOO_MANY_REQUESTS, "Too many forwarded requests");
        }
        if !live.streaming
            && inner
                .pending
                .values()
                .filter(|p| p.owner == id && !p.streaming)
                .count()
                >= MAX_LEGACY_PENDING
        {
            return proxy_error(
                StatusCode::TOO_MANY_REQUESTS,
                "Legacy clients are limited to two concurrent requests",
            );
        }
        inner.pending.insert(
            req_id.clone(),
            Pending {
                owner: id.to_owned(),
                generation: live.generation.clone(),
                head: Some(head_tx),
                body: body_tx,
                error: terminal_error.clone(),
                streaming: live.streaming,
            },
        );
    }
    let mut guard = PendingGuard {
        state: state.clone(),
        id: req_id.clone(),
        wire: live.tx.clone(),
        upload: None,
    };
    let result=async {
        let (parts,body)=request.into_parts();
        let mut upload_done=None;
        let mut payload=json!({"type":"http_request","req_id":req_id,"method":parts.method.as_str(),"path":path,"headers":request_headers(&parts.headers,live.streaming,state.access_token.as_deref())});
        if live.streaming {
            payload["stream"]=json!(true);
            send_wire(&live.tx,payload).await?;
            // Pump the request concurrently: a local endpoint may respond while
            // consuming an upload (e.g. a streamed echo or an early rejection).
            let upload_wire=live.tx.clone();let upload_id=req_id.clone();
            let (done_tx,done_rx)=oneshot::channel();upload_done=Some(done_rx);
            let upload=tokio::spawn(async move {
                let result=async {
                    let mut body=body.into_data_stream();
                    while let Some(bytes)=tokio::time::timeout(Duration::from_secs(120),body.next()).await.map_err(|_|proxy_error(StatusCode::REQUEST_TIMEOUT,"Upload stalled"))? {
                        let bytes=bytes.map_err(|e|proxy_error(StatusCode::BAD_REQUEST,e))?;
                        for bytes in bytes.chunks(CHUNK) { send_wire(&upload_wire,json!({"type":"http_request_chunk","req_id":upload_id,"body_b64":B64.encode(bytes)})).await?; }
                    }
                    send_wire(&upload_wire,json!({"type":"http_request_end","req_id":upload_id})).await
                }.await;
                let _=done_tx.send(result.is_ok());
                if result.is_err(){let _=upload_wire.try_send(json!({"type":"http_cancel","req_id":upload_id}));}
            });
            guard.upload=Some(upload.abort_handle());
        } else {
            let bytes=axum::body::to_bytes(body,V1_LIMIT).await.map_err(|_|proxy_error(StatusCode::PAYLOAD_TOO_LARGE,"Legacy client supports at most 16 MiB; upgrade client for streaming"))?;
            payload["body_b64"]=json!(B64.encode(bytes));
            send_wire(&live.tx,payload).await?;
        }
        let mut head_rx=head_rx;
        let head=if let Some(done)=upload_done {
            tokio::select! {
                head=&mut head_rx=>head.map_err(|_|proxy_error(StatusCode::BAD_GATEWAY,"Client disconnected"))?,
                result=done=>{
                    if result!=Ok(true){return Err(proxy_error(StatusCode::BAD_REQUEST,"Upload interrupted"));}
                    tokio::time::timeout(REQUEST_TIMEOUT,head_rx).await.map_err(|_|proxy_error(StatusCode::GATEWAY_TIMEOUT,"Client timeout"))?
                        .map_err(|_|proxy_error(StatusCode::BAD_GATEWAY,"Client disconnected"))?
                }
            }
        }else{
            tokio::time::timeout(REQUEST_TIMEOUT,head_rx).await.map_err(|_|proxy_error(StatusCode::GATEWAY_TIMEOUT,"Client timeout"))?
                .map_err(|_|proxy_error(StatusCode::BAD_GATEWAY,"Client disconnected"))?
        };
        let mut status=StatusCode::from_u16(head["status"].as_u64().unwrap_or(502) as u16).unwrap_or(StatusCode::BAD_GATEWAY);
        let pairs=header_pairs(&head["headers"]);
        let content_type=pairs.iter().find(|(k,_)|k.eq_ignore_ascii_case("content-type")).map(|(_,v)|v.as_str()).unwrap_or("");
        let is_html=content_type.to_ascii_lowercase().contains("text/html");
        let mut response=Response::new(response_body(body_rx,guard,terminal_error));
        if is_html {
            let bytes=axum::body::to_bytes(std::mem::replace(response.body_mut(),Body::empty()),HTML_LIMIT).await
                .map_err(|_|proxy_error(StatusCode::BAD_GATEWAY,"HTML response exceeds 4 MiB rewrite limit"))?;
            *response.body_mut()=Body::from(rewrite_html(id,&String::from_utf8_lossy(&bytes)));
        }
        for (name,value) in pairs {
            if hop_header(&name) || (is_html && name.eq_ignore_ascii_case("content-encoding")) { continue; }
            let value=if name.eq_ignore_ascii_case("location") { rewrite_location(id,&value) }
                else if name.eq_ignore_ascii_case("set-cookie") { let Some(cookie)=rewrite_cookie(id,&value)else{continue;};cookie }
                else if is_html && name.eq_ignore_ascii_case("content-type") { "text/html; charset=utf-8".to_owned() }
                else { value };
            if let (Ok(name),Ok(value))=(HeaderName::try_from(name),HeaderValue::from_bytes(value.as_bytes())) { response.headers_mut().append(name,value); }
        }
        // Preserve HEAD semantics while still consuming peer data through cleanup.
        if parts.method==axum::http::Method::HEAD { *response.body_mut()=Body::empty(); }
        if status==StatusCode::SWITCHING_PROTOCOLS { status=StatusCode::BAD_GATEWAY; }
        *response.status_mut()=status;
        Ok(response)
    }.await;
    if result.is_err() {
        state.inner.lock().unwrap().pending.remove(&req_id);
        let _ = live
            .tx
            .try_send(json!({"type":"http_cancel","req_id":req_id}));
    }
    result.unwrap_or_else(|response| response)
}
async fn send_wire(tx: &Wire, value: Value) -> Result<(), Response> {
    tokio::time::timeout(REQUEST_TIMEOUT, tx.send(value))
        .await
        .map_err(|_| proxy_error(StatusCode::GATEWAY_TIMEOUT, "Forwarding queue timeout"))?
        .map_err(|_| proxy_error(StatusCode::BAD_GATEWAY, "Client disconnected"))
}
async fn browser_upgrade(
    State(state): State<Shared>,
    Path(params): Path<HashMap<String, String>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !same_origin(&headers) {
        return proxy_error(StatusCode::FORBIDDEN, "Cross-origin WebSocket denied");
    }
    // Yêu cầu access token khi relay bật tính năng này, ngăn kẻ tấn công biết
    // client_id có thể mở WS tunnel đến máy đích mà không cần đăng nhập.
    if let Some(token) = &state.access_token {
        let provided = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer ").map(|s| s.to_string()))
            .or_else(|| {
                uri.query().and_then(|q| {
                    url::form_urlencoded::parse(q.as_bytes())
                        .find(|(k, _)| k == "token")
                        .map(|(_, v)| v.to_string())
                })
            });
        if provided.as_deref() != Some(token.as_str()) {
            return proxy_error(StatusCode::UNAUTHORIZED, "Relay access token required");
        }
    }
    let id = params.get("client_id").cloned().unwrap_or_default();
    let path = params.get("path").cloned().unwrap_or_default();
    if !matches!(
        path.as_str(),
        "shell" | "metrics" | "rdp" | "rdp/input" | "modules/qemu"
    ) {
        return proxy_error(StatusCode::NOT_FOUND, "Unknown WebSocket endpoint");
    }
    let live = {
        let inner = state.inner.lock().unwrap();
        if inner.tunnels.values().filter(|t| t.owner == id).count() >= MAX_TUNNELS {
            return proxy_error(StatusCode::TOO_MANY_REQUESTS, "Too many WebSocket tunnels");
        }
        inner
            .live
            .get(&id)
            .filter(|l| l.last_seen.elapsed() < IDLE)
            .cloned()
    };
    let Some(live) = live else {
        return proxy_error(StatusCode::SERVICE_UNAVAILABLE, "Client offline");
    };
    let target = format!(
        "/ws/{path}{}",
        manager_query(uri.query(), state.access_token.as_deref())
            .map(|query| format!("?{query}"))
            .unwrap_or_default()
    );
    ws.read_buffer_size(256 * 1024)
        .write_buffer_size(WS_WRITE_BUFFER)
        .max_write_buffer_size(WS_MAX_WRITE_BUFFER)
        .max_message_size(WS_PAYLOAD_LIMIT)
        .max_frame_size(WS_PAYLOAD_LIMIT)
        .on_upgrade(move |socket| browser_tunnel(socket, state, id, live, target, headers))
}
async fn browser_tunnel(
    socket: WebSocket,
    state: Shared,
    id: String,
    live: Live,
    target: String,
    headers: HeaderMap,
) {
    let tunnel_id = crate::random_id();
    let (open_tx, open_rx) = oneshot::channel();
    let (tx, mut rx) = mpsc::channel(32);
    let (input_ack, mut input_acks) = mpsc::channel(WS_FORWARD_WINDOW);
    {
        let mut inner = state.inner.lock().unwrap();
        if inner.tunnels.values().filter(|t| t.owner == id).count() >= MAX_TUNNELS {
            return;
        }
        inner.tunnels.insert(
            tunnel_id.clone(),
            Tunnel {
                owner: id,
                generation: live.generation,
                open: Some(open_tx),
                tx,
                input_ack: live.ws_input_flow_control.then_some(input_ack),
            },
        );
    }
    let mut socket = socket;
    let connected=send_wire(&live.tx,json!({"type":"ws_open","tunnel_id":tunnel_id,"path":target,"headers":request_headers(&headers,false,state.access_token.as_deref()),"ws_flow_control":live.ws_flow_control,"ws_input_flow_control":live.ws_input_flow_control})).await.is_ok()
        && tokio::time::timeout(Duration::from_secs(10),open_rx).await.is_ok_and(|r|r.unwrap_or(false));
    if connected {
        let mut pending_input = VecDeque::new();
        let mut pending_input_bytes = 0usize;
        loop {
            let input_deadline = pending_input
                .front()
                .map_or_else(tokio::time::Instant::now, |(sent, _)| *sent)
                + REQUEST_TIMEOUT * 2;
            tokio::select! {
                ack=input_acks.recv(),if !pending_input.is_empty()=>{
                    if ack.is_none(){break;}
                    if let Some((_, bytes)) = pending_input.pop_front() { pending_input_bytes -= bytes; }
                },
                _=tokio::time::sleep_until(input_deadline),if !pending_input.is_empty()=>break,
                outgoing=rx.recv()=>match outgoing {
                    Some(msg)=>{
                        if !tokio::time::timeout(REQUEST_TIMEOUT,socket.send(msg)).await.is_ok_and(|r|r.is_ok()){break;}
                        if live.ws_flow_control && live.tx.send(json!({"type":"ws_data_ack","tunnel_id":tunnel_id})).await.is_err(){break;}
                    },
                    None=>break
                },
                incoming=socket.recv(),if !live.ws_input_flow_control || (pending_input.len() < WS_FORWARD_WINDOW && pending_input_bytes < WS_FORWARD_BYTES)=>match incoming {
                    Some(Ok(Message::Close(_)))|None|Some(Err(_))=>break,
                    Some(Ok(Message::Binary(bytes))) if live.binary_ws => {
                        // WMB1 belongs only to the internal multiplexed link.
                        // Browser payloads are opaque, even if they start with WMB1.
                        if live.tx.send_message(Message::Binary(encode_binary_frame(&tunnel_id, &bytes))).await.is_err(){break;}
                        if live.ws_input_flow_control {
                            pending_input.push_back((tokio::time::Instant::now(), bytes.len()));
                            pending_input_bytes += bytes.len();
                        }
                    },
                    Some(Ok(msg))=>{
                        let bytes = match &msg {Message::Text(text)=>text.len(),Message::Binary(bytes)=>bytes.len(),_=>0};
                        if let Some(payload)=encode_browser_message(&tunnel_id,msg) {
                            if send_wire(&live.tx,payload).await.is_err(){break;}
                            if live.ws_input_flow_control {
                                pending_input.push_back((tokio::time::Instant::now(), bytes));
                                pending_input_bytes += bytes;
                            }
                        }
                    },
                }
            }
        }
    }
    state.inner.lock().unwrap().tunnels.remove(&tunnel_id);
    let _ = live
        .tx
        .try_send(json!({"type":"ws_close","tunnel_id":tunnel_id}));
    let _ = socket.close().await;
}

fn encode_binary_frame(id: &str, payload: &[u8]) -> Bytes {
    debug_assert!(valid_id(id));
    let mut frame = Vec::with_capacity(5 + id.len() + payload.len());
    frame.extend_from_slice(b"WMB1");
    frame.push(id.len() as u8);
    frame.extend_from_slice(id.as_bytes());
    frame.extend_from_slice(payload);
    frame.into()
}

fn decode_binary_frame(frame: Bytes) -> Option<(String, Bytes)> {
    if frame.get(..4)? != b"WMB1" {
        return None;
    }
    let id_length = *frame.get(4)? as usize;
    let end = 5usize.checked_add(id_length)?;
    let id = std::str::from_utf8(frame.get(5..end)?).ok()?;
    if !valid_id(id) || frame.len().checked_sub(end)? > WS_PAYLOAD_LIMIT {
        return None;
    }
    Some((id.to_owned(), frame.slice(end..)))
}

fn relay_binary_frame(state: &Shared, identity: &str, generation: &str, frame: Bytes, wire: &Wire) {
    let Some((id, payload)) = decode_binary_frame(frame) else {
        return;
    };
    let target = {
        let mut inner = state.inner.lock().unwrap();
        let Some(live) = inner.live.get_mut(identity) else {
            return;
        };
        if live.generation != generation || !live.binary_ws {
            return;
        }
        live.last_seen = Instant::now();
        inner
            .tunnels
            .get(&id)
            .filter(|tunnel| tunnel.owner == identity && tunnel.generation == generation)
            .map(|tunnel| tunnel.tx.clone())
    };
    if let Some(target) = target
        && target.try_send(Message::Binary(payload)).is_err()
    {
        state.inner.lock().unwrap().tunnels.remove(&id);
        let _ = wire.try_send(json!({"type":"ws_close","tunnel_id":id}));
    }
}

fn encode_browser_message(id: &str, message: Message) -> Option<Value> {
    match message {
        Message::Binary(b) => {
            Some(json!({"type":"ws_data","tunnel_id":id,"kind":"binary","body_b64":B64.encode(b)}))
        }
        Message::Text(t) => {
            Some(json!({"type":"ws_data","tunnel_id":id,"kind":"text","text":t.as_str()}))
        }
        _ => None,
    }
}
fn decode_browser_message(data: &Value) -> Option<Message> {
    if data["kind"] == "binary" {
        B64.decode(text_field(data, "body_b64"))
            .ok()
            .filter(|b| b.len() <= WS_PAYLOAD_LIMIT)
            .map(|b| Message::Binary(b.into()))
    } else {
        Some(Message::Text(text_field(data, "text").to_owned().into()))
    }
}

fn rewrite_location(id: &str, location: &str) -> String {
    if location.starts_with('/') && !location.starts_with("//") && !location.starts_with("/winmng/")
    {
        format!("/winmng/{id}/web{location}")
    } else {
        location.to_owned()
    }
}
fn rewrite_cookie(id: &str, cookie: &str) -> Option<String> {
    if cookie
        .split(';')
        .next()
        .and_then(|pair| pair.split_once('='))
        .is_some_and(|(name, _)| name.trim().eq_ignore_ascii_case(ADMIN_COOKIE))
    {
        return None;
    }
    // A client-scoped cookie must cover both /web and /wsp for authenticated WS.
    let prefix = format!("/winmng/{id}/");
    let mut output = cookie
        .split(';')
        .filter(|piece| {
            let lower = piece.trim().to_ascii_lowercase();
            !lower.starts_with("path=") && !lower.starts_with("domain=")
        })
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("; ");
    output.push_str("; Path=");
    output.push_str(&prefix);
    Some(output)
}
fn rewrite_html(id: &str, html: &str) -> String {
    // URL/cookie path rewriting is not an origin sandbox: proxied active
    // content still shares this origin with other machines and the relay UI.
    let base = format!("/winmng/{id}/web");
    let mut output = html.to_owned();
    // Older external QEMU packages used an API-prefixed WebSocket URL.
    // Normalize only that endpoint before the general HTTP URL rewrite.
    for quote in [char::from(39), char::from(34), char::from(96)] {
        output = output.replace(
            &format!("{quote}/api/modules/qemu/ws?"),
            &format!("{quote}/ws/modules/qemu?"),
        );
    }
    // Rewrite document resource attributes; leave protocol-relative external
    // resources and the client's existing buildWsUrl('/ws/...') intact.
    for attr in [
        "href=\"",
        "href='",
        "src=\"",
        "src='",
        "action=\"",
        "action='",
    ] {
        // MiniJinja HTML-escapes URL separators emitted by url_for. Decode
        // slash entities only inside URL attributes: decoding the document
        // would turn escaped user markup into active HTML.
        output = normalize_url_slashes(&output, attr, attr.chars().last().unwrap());
        output = rewrite_prefix(&output, &format!("{attr}/"), &format!("{attr}{base}/"));
    }
    output = normalize_url_slashes(&output, "url(", ')');
    for pattern in ["url(/", "url(\"/", "url('/"] {
        let replacement = format!("{}{base}/", &pattern[..pattern.len() - 1]);
        output = rewrite_prefix(&output, pattern, &replacement);
    }
    // Existing scripts assign download links and iframe URLs directly.
    for quote in ['\'', '\"', '`'] {
        for root in [
            "api/",
            "static/",
            "module_gui/",
            "app_modules",
            "module_store",
            "monitor",
            "file_manager",
            "shell",
            "settings",
            "login",
            "logout",
        ] {
            output = output.replace(&format!("{quote}/{root}"), &format!("{quote}{base}/{root}"));
        }
    }
    let bootstrap = URL_BOOTSTRAP.replace("__CLIENT__", id);
    if let Some(pos) = output.find('>').filter(|_| {
        output
            .trim_start()
            .to_ascii_lowercase()
            .starts_with("<head")
    }) {
        output.insert_str(pos + 1, &bootstrap);
    } else if let Some(head) = output.to_ascii_lowercase().find("<head") {
        if let Some(end) = output[head..].find('>') {
            output.insert_str(head + end + 1, &bootstrap);
        }
    } else {
        output.insert_str(0, &bootstrap);
    }
    output
}

fn normalize_url_slashes(source: &str, marker: &str, end: char) -> String {
    let mut result = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(start) = rest.find(marker) {
        let after_marker = start + marker.len();
        result.push_str(&rest[..after_marker]);
        rest = &rest[after_marker..];
        let Some(length) = rest.find(end) else {
            result.push_str(rest);
            return result;
        };
        let mut value = &rest[..length];
        while let Some(entity) = value.find("&#") {
            result.push_str(&value[..entity]);
            value = &value[entity..];
            let slash = value.find(';').filter(|end| *end <= 12).filter(|end| {
                let number = &value[2..*end];
                let parsed = if let Some(hex) = number.strip_prefix(['x', 'X']) {
                    u32::from_str_radix(hex, 16)
                } else {
                    number.parse::<u32>()
                };
                parsed == Ok(47)
            });
            if let Some(end) = slash {
                result.push('/');
                value = &value[end + 1..];
            } else {
                result.push_str("&#");
                value = &value[2..];
            }
        }
        result.push_str(value);
        rest = &rest[length..];
    }
    result.push_str(rest);
    result
}

fn rewrite_prefix(source: &str, needle: &str, replacement: &str) -> String {
    let mut result = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(pos) = rest.find(needle) {
        result.push_str(&rest[..pos]);
        let after = &rest[pos + needle.len()..];
        if after.starts_with('/') || after.starts_with("winmng/") {
            result.push_str(needle);
        } else {
            result.push_str(replacement);
        }
        rest = after;
    }
    result.push_str(rest);
    result
}
const URL_BOOTSTRAP: &str = r#"<script>(function(){'use strict';const base='/winmng/__CLIENT__/web',wsp='/winmng/__CLIENT__/wsp';function route(value,ws){if(typeof value!=='string')return value;try{const u=new URL(value,location.href);if(u.host!==location.host||u.pathname.startsWith('/winmng/'))return value;return(ws?wsp:base)+u.pathname+u.search+u.hash;}catch(_){}return value;}const fetch0=window.fetch;window.fetch=function(input,init){if(typeof input==='string'||input instanceof URL)input=route(String(input),false);else if(input instanceof Request)input=new Request(new URL(route(input.url,false),location.href),input);return fetch0.call(this,input,init);};const open0=XMLHttpRequest.prototype.open;XMLHttpRequest.prototype.open=function(method,url,...rest){return open0.call(this,method,route(String(url),false),...rest);};const WS=window.WebSocket;window.WebSocket=new Proxy(WS,{construct(target,args){let value=String(args[0]);try{const u=new URL(value,location.href);if(u.host===location.host&&!u.pathname.startsWith('/winmng/')){u.pathname=wsp+u.pathname;value=u.href;}}catch(_){}args[0]=value;return Reflect.construct(target,args);}});document.addEventListener('click',function(event){const a=event.target.closest&&event.target.closest('a[href]');if(a)a.setAttribute('href',route(a.getAttribute('href'),false));},true);})();</script>"#;

async fn home() -> Html<&'static str> {
    Html(HOME_HTML)
}

async fn settings_page() -> Html<&'static str> {
    Html(SETTINGS_HTML)
}

async fn admin_page() -> Html<&'static str> {
    Html(ADMIN_HTML)
}

async fn relay_static(Path(path): Path<String>) -> Response {
    let Some((content_type, bytes)) = crate::assets::static_asset(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut response = bytes.into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AdminLogin {
    password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelaySettingsPatch {
    http: crate::config::HttpConfig,
}

fn read_admin_hash(root: &FsPath) -> io::Result<Option<String>> {
    let path = root.join("pass.hash");
    match std::fs::read_to_string(path) {
        Ok(value) => {
            let hash = value.trim().to_owned();
            if !hash.starts_with("scrypt:") && !hash.starts_with("pbkdf2:sha256:") {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Unsupported admin password hash format",
                ));
            }
            Ok(Some(hash))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn admin_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .map(str::trim)
        .find_map(|part| {
            let (name, value) = part.split_once('=')?;
            (name == ADMIN_COOKIE).then_some(value)
        })
}

fn admin_authorized(state: &Relay, headers: &HeaderMap) -> bool {
    let Some(token) = admin_cookie(headers) else {
        return false;
    };
    let Ok(mut sessions) = state.admin_sessions.lock() else {
        return false;
    };
    match sessions.get(token) {
        Some(created) if created.elapsed() < Duration::from_secs(4 * 60 * 60) => true,
        _ => {
            sessions.remove(token);
            false
        }
    }
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        axum::Json(json!({"error":"Admin password required"})),
    )
        .into_response()
}

async fn admin_login(
    State(state): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request<Body>,
) -> Response {
    if !same_origin(request.headers()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let ip = peer.ip();
    if let Some(wait) = state.admin_attempts.retry_after(ip) {
        return crate::auth::login_locked_response(wait);
    }
    let secure = state.https
        || request
            .headers()
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|origin| origin.starts_with("https://"));
    let axum::Json(form) = match axum::Json::<AdminLogin>::from_request(request, &state).await {
        Ok(form) => form,
        Err(error) => return error.into_response(),
    };
    if form.password.len() > 4096 {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let hash = state.admin_hash.lock().unwrap().clone();
    let Some(hash) = hash else {
        return unauthorized();
    };
    let Ok(permit) = state.admin_crypto.clone().try_acquire_owned() else {
        return proxy_error(
            StatusCode::TOO_MANY_REQUESTS,
            "Password verification busy; retry shortly",
        );
    };
    let password = form.password;
    let worker_state = state.clone();
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        worker_state
            .admin_attempts
            .verify_password(ip, &hash, &password)
    })
    .await;
    match result {
        Ok(crate::auth::LoginResult::Valid) => {}
        Ok(crate::auth::LoginResult::Incorrect) => return unauthorized(),
        Ok(crate::auth::LoginResult::Locked(wait)) => {
            return crate::auth::login_locked_response(wait);
        }
        Err(_) => {
            return proxy_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Password verification failed",
            );
        }
    }
    let token = crate::random_id();
    {
        let mut sessions = state.admin_sessions.lock().unwrap();
        sessions.retain(|_, created| created.elapsed() < Duration::from_secs(4 * 60 * 60));
        if sessions.len() >= 1024
            && let Some(oldest) = sessions
                .iter()
                .min_by_key(|(_, created)| *created)
                .map(|(key, _)| key.clone())
        {
            sessions.remove(&oldest);
        }
        sessions.insert(token.clone(), Instant::now());
    }
    let mut response = axum::Json(json!({"status":"ok"})).into_response();
    let cookie = format!(
        "{ADMIN_COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age=14400{}",
        if secure { "; Secure" } else { "" }
    );
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

async fn admin_logout(State(state): State<Shared>, headers: HeaderMap) -> Response {
    if !same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(token) = admin_cookie(&headers) {
        state.admin_sessions.lock().unwrap().remove(token);
    }
    let secure = state.https
        || headers
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|origin| origin.starts_with("https://"));
    let mut response = axum::Json(json!({"status":"ok"})).into_response();
    let cookie = format!(
        "{ADMIN_COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0{}",
        if secure { "; Secure" } else { "" }
    );
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

async fn admin_settings(State(state): State<Shared>, headers: HeaderMap, peer: Peer) -> Response {
    if !admin_authorized(&state, &headers) {
        return unauthorized();
    }
    let address = state.address_details(&headers, Some(peer.0.0)).await;
    let root = state.admin_root.clone();
    match tokio::task::spawn_blocking(move || crate::config::load(&root)).await {
        Ok(Ok(config)) => axum::Json(json!({"http":config.http,"address":address})).into_response(),
        Ok(Err(error)) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

/// Trả về nội dung winmng.log (dành cho trang admin xem log).
async fn admin_log(State(state): State<Shared>, headers: HeaderMap) -> Response {
    if !admin_authorized(&state, &headers) {
        return unauthorized();
    }
    let root = state.admin_root.clone();
    let log_path = root.join("winmng.log");
    match tokio::task::spawn_blocking(move || fs::read_to_string(&log_path)).await {
        Ok(Ok(contents)) => (
            StatusCode::OK,
            [("content-type", "text/plain; charset=utf-8")],
            contents,
        )
            .into_response(),
        Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => {
            (StatusCode::NOT_FOUND, "No log file yet").into_response()
        }
        Ok(Err(error)) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

async fn save_admin_settings(State(state): State<Shared>, request: Request<Body>) -> Response {
    if !same_origin(request.headers()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !admin_authorized(&state, request.headers()) {
        return unauthorized();
    }
    let axum::Json(patch) =
        match axum::Json::<RelaySettingsPatch>::from_request(request, &state).await {
            Ok(patch) => patch,
            Err(error) => return error.into_response(),
        };
    if let Err(error) = patch.http.validate() {
        return (StatusCode::BAD_REQUEST, error.to_string()).into_response();
    }
    let root = state.admin_root.clone();
    let result = tokio::task::spawn_blocking(move || {
        crate::transport::load_tls(&root, &patch.http)?;
        crate::config::update(&root, |config| {
            config.http = patch.http;
            Ok(())
        })
    })
    .await;
    match result {
        Ok(Ok(config)) => {
            axum::Json(json!({"http":config.http,"restart_required":true})).into_response()
        }
        Ok(Err(error)) => (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

async fn clients(
    State(state): State<Shared>,
    Query(query): Query<HashMap<String, String>>,
) -> axum::Json<Value> {
    let q = query
        .get("q")
        .map(|q| {
            q.trim()
                .chars()
                .take(128)
                .collect::<String>()
                .to_lowercase()
        })
        .unwrap_or_default();
    // Only plain values are copied out under the lock; JSON is built from
    // them afterwards so a large machine list never blocks the relay.
    let mut views = {
        let inner = state.inner.lock().unwrap();
        let mut views = Vec::new();
        for (id, record) in &inner.records {
            if !valid_id(id) {
                continue;
            }
            let meta = &record["meta"];
            let field = |key: &str| meta[key].as_str().unwrap_or("");
            if !q.is_empty()
                && ![
                    id.as_str(),
                    field("hostname"),
                    field("os"),
                    field("addr"),
                    field("cpu"),
                ]
                .iter()
                .any(|value| value.to_lowercase().contains(&q))
            {
                continue;
            }
            let live = inner
                .live
                .get(id)
                .filter(|live| live.last_seen.elapsed() < IDLE);
            views.push(ClientView {
                id: id.clone(),
                online: live.is_some(),
                last_seen: record["last_seen"].as_u64().unwrap_or(0),
                first_seen: record["first_seen"].as_u64().unwrap_or(0),
                hostname: field("hostname").to_owned(),
                os: field("os").to_owned(),
                os_version: field("os_version").to_owned(),
                arch: field("arch").to_owned(),
                addr: field("addr").to_owned(),
                public_addr: live.and_then(|live| live.peer_ip).map(|ip| ip.to_string()),
                cpu: field("cpu").to_owned(),
                cpu_cores: meta["cpu_cores"].as_u64(),
                ram_gb: meta["ram_gb"].as_f64(),
                version: field("version").to_owned(),
                connect_ms: live.and_then(|live| live.connect_ms),
                rtt_ms: live.and_then(|live| live.rtt_ms),
                connect_url: format!("/winmng/{id}/web/"),
            });
        }
        views
    };
    views.sort_by(|a, b| a.id.cmp(&b.id));
    axum::Json(json!({"clients":views}))
}

/// Counters shared by the stats endpoint and the address block.
fn relay_counters(state: &Relay) -> RelayCounters {
    let (total, online) = {
        let inner = state.inner.lock().unwrap();
        (
            inner.records.len(),
            inner
                .live
                .iter()
                .filter(|(id, live)| {
                    inner.records.contains_key(*id) && live.last_seen.elapsed() < IDLE
                })
                .count(),
        )
    };
    RelayCounters {
        total,
        online,
        uptime: state.started.elapsed().as_secs(),
    }
}

/// Public machine list plus relay counters used by the start page.
async fn stats(State(state): State<Shared>, headers: HeaderMap, peer: Peer) -> axum::Json<Value> {
    let counters = relay_counters(&state);
    let address = state.address_info(&headers, Some(peer.0.0)).await;
    axum::Json(json!({
        "total": counters.total,
        "online": counters.online,
        "offline": counters.total.saturating_sub(counters.online),
        "uptime": counters.uptime,
        "refresh_ms": PAGE_REFRESH_MS,
        "stagger_ms": PAGE_STAGGER_MS,
        "offline_retention_days": OFFLINE_RETENTION.as_secs() / (24 * 60 * 60),
        "address": address,
    }))
}

/// Delete a machine from the relay registry. The admin must be signed in,
/// and a machine that is still online is refused.
async fn delete_client(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if !same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !admin_authorized(&state, &headers) {
        return unauthorized();
    }
    if !valid_id(&id) {
        return (StatusCode::BAD_REQUEST, "Invalid client ID").into_response();
    }
    if !remove_client(&state, &id) {
        return (
            StatusCode::CONFLICT,
            axum::Json(json!({"error":"Client not found or still online"})),
        )
            .into_response();
    }
    if let Err(error) = save_state(&state).await {
        crate::logging::error(format!("[Relay] cannot persist client removal: {error}"));
    }
    axum::Json(json!({"status":"ok","id":id})).into_response()
}

const HOME_HTML: &str = crate::assets::RELAY_HOME;

const SETTINGS_HTML: &str = crate::assets::RELAY_SETTINGS;

const ADMIN_HTML: &str = crate::assets::RELAY_ADMIN;

// Outbound manager connection -------------------------------------------------
/// Default relay listener port when a bare IP/host is configured.
pub const DEFAULT_RELAY_PORT: u16 = 8766;
/// Fixed wait before reconnecting to a relay that failed.
const RECONNECT_WAIT: Duration = Duration::from_secs(2);
/// Spacing between concurrent relay connections by relay index.
const CONNECT_STAGGER: Duration = Duration::from_millis(300);

/// Normalize one configured relay into a full base URL.
///
/// Accepts `ip`, `ip:port`, `host:port`, `http://…`, `https://…`, `ws://…`
/// and `wss://…`. A bare address gets `http://` and the default relay port;
/// an explicit scheme is respected as written (so a reverse-proxied
/// `https://relay.example` keeps the scheme's default port). Bracketed IPv6
/// addresses keep their brackets while a port is added.
pub fn normalize_relay(server: &str) -> Option<String> {
    let trimmed = server.trim();
    if trimmed.is_empty() || trimmed.len() > crate::config::MAX_RELAY_URL || trimmed.contains('\0')
    {
        return None;
    }
    let (scheme, rest) = match trimmed.split_once("://") {
        Some((scheme, rest)) => {
            let scheme = scheme.to_ascii_lowercase();
            let scheme = match scheme.as_str() {
                "http" | "ws" => "http",
                "https" | "wss" => "https",
                _ => return None,
            };
            (scheme, rest)
        }
        None => ("http", trimmed),
    };
    let rest = rest.split(['/', '?', '#']).next().unwrap_or("");
    if rest.is_empty() {
        return None;
    }
    let has_port = if rest.starts_with('[') {
        // [ipv6] or [ipv6]:port
        let inner = rest.strip_prefix('[')?;
        let end = inner.find(']')?;
        let after = &inner[end + 1..];
        if after.is_empty() {
            false
        } else {
            let port = after.strip_prefix(':')?;
            validate_port(port)?;
            true
        }
    } else {
        match rest.rsplit_once(':') {
            Some((host, port)) => {
                if host.contains(':') {
                    // Unbracketed IPv6 without a port is ambiguous; reject it so
                    // the operator gets a clear error instead of a wrong host.
                    return None;
                }
                if host.is_empty() {
                    return None;
                }
                validate_port(port)?;
                true
            }
            None => false,
        }
    };
    // Canonicalize so the same relay cannot be configured twice: hosts are
    // case-insensitive and the scheme's default port (80/443) is redundant.
    let (host, port) = if let Some(inner) = rest.strip_prefix('[') {
        let end = inner.find(']')?;
        let host = format!("[{}]", &inner[..end]);
        let port = inner[end + 1..]
            .strip_prefix(':')
            .and_then(|port| port.parse::<u16>().ok());
        (host, port)
    } else {
        match rest.rsplit_once(':') {
            Some((host, port)) => (host.to_owned(), port.parse::<u16>().ok()),
            None => (rest.to_owned(), None),
        }
    };
    let host = host.to_ascii_lowercase();
    let explicit_scheme = trimmed.contains("://");
    let default_port = if scheme == "https" { 443 } else { 80 };
    let authority = match port {
        Some(port) if port == default_port => host,
        Some(port) => format!("{host}:{port}"),
        None if has_port => return None,
        None if explicit_scheme => host,
        None => format!("{host}:{DEFAULT_RELAY_PORT}"),
    };
    Some(format!("{scheme}://{authority}"))
}

fn validate_port(port: &str) -> Option<()> {
    match port.parse::<u16>() {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(()),
    }
}

/// Merge the legacy `server` URL and `relay.servers` into one normalized,
/// deduplicated list of at most `MAX_RELAY_SERVERS` relays. Invalid entries are
/// skipped so one bad URL cannot stop the manager from starting; `strict`
/// (used by the relay CLI commands, which are about the relay list) reports
/// them as errors instead.
pub fn relay_targets(
    legacy: Option<&str>,
    servers: &[String],
    strict: bool,
) -> Result<Vec<String>, String> {
    let mut raw: Vec<String> = legacy
        .into_iter()
        .chain(servers.iter().map(String::as_str))
        .filter(|server| !server.trim().is_empty())
        .map(str::to_owned)
        .collect();
    crate::config::dedup_servers(&mut raw);
    let mut targets = Vec::with_capacity(raw.len());
    for server in &raw {
        let Some(normalized) = normalize_relay(server) else {
            let message = format!("Invalid relay URL: {server}");
            if strict {
                return Err(message);
            }
            crate::logging::error(format!("{message} (skipped)"));
            continue;
        };
        if !targets.contains(&normalized) {
            targets.push(normalized);
        }
    }
    if targets.len() > crate::config::MAX_RELAY_SERVERS {
        return Err(format!(
            "Too many relays: {} configured, at most {} are supported",
            targets.len(),
            crate::config::MAX_RELAY_SERVERS
        ));
    }
    Ok(targets)
}

/// Host (without brackets) and explicit port of a relay URL. The port stays
/// `None` unless the operator wrote one, so a bare IP can match every entry on
/// that host.
pub fn relay_host(server: &str) -> Option<(String, Option<u16>)> {
    let trimmed = server.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    let rest = match trimmed.split_once("://") {
        Some((scheme, rest)) => {
            let scheme = scheme.to_ascii_lowercase();
            if !matches!(scheme.as_str(), "http" | "https" | "ws" | "wss") {
                return None;
            }
            rest
        }
        None => trimmed,
    };
    let rest = rest.split(['/', '?', '#']).next().unwrap_or("");
    if let Some(inner) = rest.strip_prefix('[') {
        let end = inner.find(']')?;
        let host = inner[..end].to_owned();
        let port = match inner[end + 1..].strip_prefix(':') {
            Some(port) => Some(port.parse::<u16>().ok().filter(|port| *port > 0)?),
            None if inner[end + 1..].is_empty() => None,
            None => return None,
        };
        Some((host, port))
    } else {
        match rest.rsplit_once(':') {
            Some((host, port)) if !host.contains(':') && !host.is_empty() => Some((
                host.to_owned(),
                Some(port.parse::<u16>().ok().filter(|p| *p > 0)?),
            )),
            Some(_) => None,
            None if !rest.is_empty() => Some((rest.to_owned(), None)),
            None => None,
        }
    }
}

/// True when `entry` should be removed for the `--remove-relay` argument.
/// A bare host/IP matches every entry on that host; `host:port` matches only
/// that exact endpoint.
pub fn relay_matches(entry: &str, target: &str) -> bool {
    let Some((entry_host, entry_port)) = relay_host(entry) else {
        return false;
    };
    let Some((target_host, target_port)) = relay_host(target) else {
        return false;
    };
    entry_host.eq_ignore_ascii_case(&target_host)
        && target_port.is_none_or(|port| entry_port == Some(port))
}

/// The same URL over the other WebSocket scheme (ws <-> wss), moving to the
/// scheme's default port (80/443) since a redirect to TLS points there.
fn alternate_scheme(url: &str) -> String {
    let (from, to) = if url.starts_with("ws://") {
        ("ws://", "wss://")
    } else if url.starts_with("wss://") {
        ("wss://", "ws://")
    } else {
        return url.to_owned();
    };
    let rest = &url[from.len()..];
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };
    // Drop an explicit port, keeping a bracketed IPv6 host intact.
    let host = if authority.starts_with('[') {
        match authority.find(']') {
            Some(end) => &authority[..=end],
            None => authority,
        }
    } else {
        authority.split(':').next().unwrap_or(authority)
    };
    format!("{to}{host}{path}")
}

fn control_url(server: &str) -> String {
    let base = normalize_relay(server).unwrap_or_else(|| server.trim().to_owned());
    let base = base.trim_end_matches('/');
    // A relay behind an HTTPS-only proxy (a hosted platform, or port 443)
    // answers plain HTTP with a redirect, which aborts the WebSocket
    // handshake. Use TLS whenever the URL says https or the port is 443; a
    // custom port on an explicit http:// stays plain.
    let secure = if let Some(s) = base.strip_prefix("https://") {
        return format!("wss://{s}/winmng/ws");
    } else if base.starts_with("wss://") {
        return format!("{base}/winmng/ws");
    } else if let Some(s) = base
        .strip_prefix("http://")
        .or_else(|| base.strip_prefix("ws://"))
    {
        // Port 443 is TLS even when written as http.
        relay_host(s).is_some_and(|(_, port)| port == Some(443))
    } else {
        relay_host(base).is_some_and(|(_, port)| port == Some(443))
    };
    let host = base
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(base)
        .trim_end_matches('/');
    // The scheme's default port is never written, so switching http:443 to
    // TLS does not leave a redundant :443 in the URL.
    let host = host.strip_suffix(":443").unwrap_or(host);
    format!("{}://{host}/winmng/ws", if secure { "wss" } else { "ws" })
}

/// Resolve the shared forward-client ID once, before any relay task starts,
/// so concurrent connections cannot each generate and persist a different ID.
async fn forward_client_id(root: &FsPath) -> Option<String> {
    let path = root.join("winmng_client_id.txt");
    if let Ok(value) = tokio::fs::read_to_string(&path).await
        && valid_id(value.trim())
    {
        return Some(value.trim().to_owned());
    }
    let id = crate::client_id();
    match tokio::fs::write(&path, &id).await {
        Ok(()) => Some(id),
        Err(error) => {
            crate::logging::error(format!("[Forward] cannot persist client id: {error}"));
            None
        }
    }
}

fn relay_ca_connector(path: &FsPath) -> Result<Connector, String> {
    use tokio_rustls::rustls::{
        self, RootCertStore,
        pki_types::{CertificateDer, pem::PemObject},
    };
    const LIMIT: u64 = 1024 * 1024;
    let file =
        std::fs::File::open(path).map_err(|_| "Cannot read WINMNG_RELAY_CA_CERT".to_owned())?;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Cannot read WINMNG_RELAY_CA_CERT".to_owned())?;
    if bytes.len() as u64 > LIMIT {
        return Err("WINMNG_RELAY_CA_CERT exceeds 1 MiB".into());
    }
    let certificates = CertificateDer::pem_slice_iter(&bytes)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "Invalid WINMNG_RELAY_CA_CERT PEM".to_owned())?;
    if certificates.is_empty() {
        return Err("WINMNG_RELAY_CA_CERT contains no certificates".into());
    }
    let mut roots = RootCertStore::empty();
    for certificate in certificates {
        roots
            .add(certificate)
            .map_err(|_| "Invalid WINMNG_RELAY_CA_CERT certificate".to_owned())?;
    }
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(|error| error.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Connector::Rustls(Arc::new(config)))
}

/// Connect to every configured relay concurrently, one task per relay with a
/// 300 ms stagger by index so they do not all connect in the same instant.
pub fn start_clients(
    servers: Vec<String>,
    local_addr: SocketAddr,
    root: PathBuf,
    relay_token: Option<String>,
) {
    tokio::spawn(async move {
        let Some(id) = forward_client_id(&root).await else {
            return;
        };
        for (index, server) in servers.into_iter().enumerate() {
            let relay_token = relay_token.clone();
            let id = id.clone();
            tokio::spawn(async move {
                let stagger = CONNECT_STAGGER * index as u32;
                if !stagger.is_zero() {
                    tokio::time::sleep(stagger).await;
                }
                start_client_with_token(server, local_addr, relay_token, id).await;
            });
        }
    });
}

pub async fn start_client_with_token(
    server: String,
    local_addr: SocketAddr,
    relay_token: Option<String>,
    id: String,
) {
    let local_addr = local_endpoint(local_addr);
    let label = format!("[Forward {server}]");
    let http = match reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .pool_max_idle_per_host(4)
        .connect_timeout(Duration::from_secs(8))
        .build()
    {
        Ok(client) => client,
        Err(e) => {
            crate::logging::error(format!("{label} HTTP client: {e}"));
            return;
        }
    };
    let url = control_url(&server);
    let connector = match std::env::var_os("WINMNG_RELAY_CA_CERT") {
        Some(path) => match relay_ca_connector(FsPath::new(&path)) {
            Ok(connector) => Some(connector),
            Err(error) => {
                crate::logging::error(format!("{label} CA certificate: {error}"));
                return;
            }
        },
        None => None,
    };
    println!("{label} connecting id={id}");
    let mut url = url;
    let mut retried = false;
    loop {
        match client_connection_with_token(
            &url,
            &id,
            local_addr,
            http.clone(),
            relay_token.clone(),
            connector.clone(),
        )
        .await
        {
            Ok(()) => retried = false,
            Err(e) => {
                crate::logging::error(format!(
                    "{label} reconnect in {}s: {e}",
                    RECONNECT_WAIT.as_secs()
                ));
                // A relay behind an HTTPS-only proxy answers plain HTTP with a
                // redirect, which aborts the handshake. Try the other scheme
                // once right away and keep whichever answered.
                if !retried && e.starts_with("HTTP error") {
                    url = alternate_scheme(&url);
                    retried = true;
                    continue;
                }
                retried = false;
            }
        }
        // Fixed wait between attempts: every relay retries at the same pace,
        // so a dead relay cannot spin the manager or starve the healthy ones.
        tokio::time::sleep(RECONNECT_WAIT).await;
    }
}
#[allow(dead_code)]
async fn client_connection(
    url: &str,
    id: &str,
    local_addr: SocketAddr,
    http: reqwest::Client,
) -> Result<(), String> {
    client_connection_with_token(url, id, local_addr, http, configured_token(), None).await
}

async fn client_connection_with_token(
    url: &str,
    id: &str,
    local_addr: SocketAddr,
    http: reqwest::Client,
    relay_token: Option<String>,
    connector: Option<Connector>,
) -> Result<(), String> {
    let (socket, _) = tokio::time::timeout(
        Duration::from_secs(10),
        connect_async_tls_with_config(url, Some(websocket_config()), true, connector),
    )
    .await
    .map_err(|_| "Relay connection timeout".to_owned())?
    .map_err(|e| e.to_string())?;
    let (mut sink, mut source) = socket.split();
    let (tx, mut rx) = Wire::channel(8);
    let mut writer = tokio::spawn(async move {
        while let Some(value) = rx.recv().await {
            let value = match value {
                Message::Text(text) => ClientMessage::Text(text.as_str().to_owned().into()),
                Message::Binary(bytes) => ClientMessage::Binary(bytes),
                _ => continue,
            };
            if !tokio::time::timeout(REQUEST_TIMEOUT, sink.send(value))
                .await
                .is_ok_and(|r| r.is_ok())
            {
                break;
            }
        }
        let _ = sink.close().await;
    });
    let _writer_guard = AbortOnDrop(writer.abort_handle());
    let mut host = sysinfo::System::new();
    host.refresh_memory();
    host.refresh_cpu_list(sysinfo::CpuRefreshKind::nothing());
    let cpu = host
        .cpus()
        .first()
        .map(|cpu| cpu.brand().trim().to_owned())
        .unwrap_or_default();
    let mut hello = json!({
        "type":"hello","id":id,"port":local_addr.port(),"addr":local_addr.ip().to_string(),
        "hostname":sysinfo::System::host_name().unwrap_or_default(),
        "os":sysinfo::System::name().unwrap_or_default(),
        "os_version":sysinfo::System::os_version().unwrap_or_default(),
        "arch":std::env::consts::ARCH,
        "cpu":cpu,
        "cpu_cores":std::thread::available_parallelism().map(usize::from).unwrap_or(1),
        "ram_gb":host.total_memory() as f64 / 1_073_741_824.0,
        "version":env!("CARGO_PKG_VERSION"),
        "stream":true,"binary_ws":true,"ws_flow_control":true,"ws_input_flow_control":true
    });
    if let Some(token) = relay_token {
        hello["token"] = Value::String(token);
    }
    tx.send(hello).await.map_err(|e| e.to_string())?;
    let permits = Arc::new(Semaphore::new(MAX_PENDING));
    let mut jobs = JoinSet::new();
    let mut requests: HashMap<String, ByteTx> = HashMap::new();
    let mut request_jobs: HashMap<String, tokio::task::AbortHandle> = HashMap::new();
    let legacy_permits = Arc::new(Semaphore::new(MAX_LEGACY_PENDING));
    let mut tunnels: HashMap<String, mpsc::Sender<ClientMessage>> = HashMap::new();
    let mut tunnel_credits: HashMap<String, mpsc::Sender<()>> = HashMap::new();
    let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
    let mut streaming = false;
    let mut binary_ws = false;
    let mut ws_flow_control = false;
    let mut ws_input_flow_control = false;
    let mut heartbeat_ack = false;
    let mut relay_seen = Instant::now();
    loop {
        tokio::select! {
            _=&mut writer=>break,
            _=heartbeat.tick()=>{
                if heartbeat_ack && relay_seen.elapsed() > IDLE {break;}
                if tx.send(json!({"type":"hb","id":id})).await.is_err(){break;}
            },
            result=jobs.join_next(),if !jobs.is_empty()=>{
                if let Some(Ok((key,is_tunnel)))=result{if is_tunnel{tunnels.remove(&key);tunnel_credits.remove(&key);}else{requests.remove(&key);request_jobs.remove(&key);}}
            },
            message=source.next()=>{
                relay_seen = Instant::now();
                let message=match message {
                    Some(Ok(ClientMessage::Text(t)))=>t,
                    Some(Ok(ClientMessage::Binary(frame)))=>{
                        if binary_ws && let Some((key,payload))=decode_binary_frame(frame)
                            && let Some(tunnel)=tunnels.get(&key)
                            && tunnel.try_send(ClientMessage::Binary(payload)).is_err()
                        {tunnels.remove(&key);}
                        continue;
                    },
                    Some(Ok(ClientMessage::Ping(_)|ClientMessage::Pong(_)))=>continue,_=>break};
                let Ok(data)=serde_json::from_str::<Value>(&message)else{continue};
                match text_field(&data,"type") {
                    "hello_ack"=>{
                        streaming=data["stream"].as_bool().unwrap_or(false);
                        binary_ws=data["binary_ws"].as_bool().unwrap_or(false);
                        ws_flow_control=data["ws_flow_control"].as_bool().unwrap_or(false);
                        ws_input_flow_control=data["ws_input_flow_control"].as_bool().unwrap_or(false);
                        heartbeat_ack=data["heartbeat_ack"].as_bool().unwrap_or(false);
                    },
                    // The relay measures RTT between its `hb` and this reply.
                    "hb"|"hb_ack"=>{
                        if tx.send(json!({"type":"hb_ack"})).await.is_err(){break;}
                    },
                    "hello_error"=>{
                        return Err(text_field(&data,"error").to_owned());
                    },
                    "http_request"=>{
                        let key=text_field(&data,"req_id").to_owned();
                        if !valid_id(&key)||request_jobs.contains_key(&key){continue;}
                        let Ok(permit)=permits.clone().try_acquire_owned()else{let _=tx.send(error_payload(&key,503,"Too many concurrent requests")).await;continue;};
                        let is_streamed=data["stream"].as_bool().unwrap_or(false);
                        let legacy_permit=if is_streamed{None}else{match legacy_permits.clone().try_acquire_owned(){Ok(p)=>Some(p),Err(_)=>{let _=tx.send(error_payload(&key,503,"Too many legacy requests")).await;continue;}}};
                        let (body_tx,body_rx)=mpsc::channel(8);
                        let body=if is_streamed {requests.insert(key.clone(),body_tx);channel_body(body_rx)} else {
                            let Ok(bytes)=B64.decode(text_field(&data,"body_b64"))else{let _=tx.send(error_payload(&key,400,"Invalid request body encoding")).await;continue;};
                            if bytes.len()>V1_LIMIT {let _=tx.send(error_payload(&key,413,"Legacy request too large")).await;continue;}
                            Body::from(bytes)
                        };
                        let out=tx.clone();let client=http.clone();
                        let job_key=key.clone();
                        // A request can race hello_ack after the relay publishes
                        // this connection. Its stream flag already proves the
                        // peer supports chunked responses and duplicate headers.
                        let response_streaming=is_streamed||streaming;
                        let handle=jobs.spawn(async move {let _permit=permit;let _legacy_permit=legacy_permit;forward_http(client,local_addr,data,body,out,response_streaming).await;(key,false)});
                        request_jobs.insert(job_key,handle);
                    },
                    "http_request_chunk"=>{
                        let key=text_field(&data,"req_id");
                        if let Some(input)=requests.get(key){
                            if let Ok(bytes)=B64.decode(text_field(&data,"body_b64"))&& bytes.len()<=CHUNK && tokio::time::timeout(REQUEST_TIMEOUT,input.send(Ok(bytes.into()))).await.is_ok_and(|r|r.is_ok()){continue;}
                            requests.remove(key);
                            if let Some(job)=request_jobs.remove(key){job.abort();}
                            let _=tx.send(error_payload(key,400,"Invalid or stalled streamed upload")).await;
                        }
                    },
                    "http_request_end"=>{requests.remove(text_field(&data,"req_id"));},
                    "http_cancel"=>{let key=text_field(&data,"req_id");requests.remove(key);if let Some(job)=request_jobs.remove(key){job.abort();}},
                    "ws_open"=>{
                        let key=text_field(&data,"tunnel_id").to_owned();
                        if !valid_id(&key)||tunnels.contains_key(&key){continue;}
                        if tunnels.len()>=MAX_TUNNELS {let _=tx.send(json!({"type":"ws_open_ack","tunnel_id":key,"ok":false,"error":"Too many tunnels"})).await;continue;}
                        // The relay can publish us just before hello_ack arrives.
                        // Per-open flags make that first connection flow-controlled
                        // too, while absent flags keep legacy peers compatible.
                        let ws_flow_control=data["ws_flow_control"].as_bool().unwrap_or(ws_flow_control);
                        let ws_input_flow_control=data["ws_input_flow_control"].as_bool().unwrap_or(ws_input_flow_control);
                        let (input,receiver)=mpsc::channel(8);tunnels.insert(key.clone(),input);
                        let (credit,credits)=mpsc::channel(WS_FORWARD_WINDOW);
                        if ws_flow_control {tunnel_credits.insert(key.clone(),credit);}
                        let out=tx.clone();
                        jobs.spawn(async move {forward_websocket(local_addr,data,receiver,out,binary_ws,ws_input_flow_control,ws_flow_control.then_some(credits)).await;(key,true)});
                    },
                    "ws_data"=>{
                        let key=text_field(&data,"tunnel_id");
                        if let Some(tunnel)=tunnels.get(key){
                            let message=match decode_browser_message(&data){Some(Message::Text(t))=>Some(ClientMessage::Text(t.as_str().to_owned().into())),Some(Message::Binary(b))=>Some(ClientMessage::Binary(b)),_=>None};
                            if let Some(message)=message&& tunnel.try_send(message).is_err(){tunnels.remove(key);}
                        }
                    },
                    "ws_data_ack"=>{
                        if let Some(credit)=tunnel_credits.get(text_field(&data,"tunnel_id")){let _=credit.try_send(());}
                    },
                    "ws_close"=>{let key=text_field(&data,"tunnel_id");tunnels.remove(key);tunnel_credits.remove(key);},
                    _=>{},
                }
            }
        }
    }
    jobs.abort_all();
    writer.abort();
    Err("Relay disconnected".to_owned())
}
fn error_payload(id: &str, status: u16, message: &str) -> Value {
    json!({"type":"http_response","req_id":id,"status":status,"headers":{"Content-Type":"text/plain; charset=utf-8"},"body_b64":B64.encode(message)})
}
async fn forward_http(
    client: reqwest::Client,
    local_addr: SocketAddr,
    data: Value,
    body: Body,
    out: Wire,
    streaming: bool,
) {
    let key = text_field(&data, "req_id");
    let mut response_started = false;
    let result=async {
        let path=text_field(&data,"path");
        if !path.starts_with('/') || path.starts_with("//") {return Err("Invalid local request path".to_owned());}
        let method=reqwest::Method::from_bytes(text_field(&data,"method").as_bytes()).map_err(|e|e.to_string())?;
        let mut request=client.request(method,format!("http://{local_addr}{path}"));
        for (name,value) in header_pairs(&data["headers"]) {
            let Some(value)=manager_header(&name,&value,None)else{continue;};
            let value=if name.eq_ignore_ascii_case("origin"){format!("http://{local_addr}")}else{value};
            request=request.header(name,HeaderValue::from_bytes(value.as_bytes()).map_err(|e|e.to_string())?);
        }
        let activity=Arc::new(Mutex::new(Instant::now()));
        let body_activity=activity.clone();
        let body=stream::unfold((body.into_data_stream(),body_activity),|(mut body,activity)|async move {
            let bytes=body.next().await?;
            *activity.lock().unwrap()=Instant::now();
            Some((bytes,(body,activity)))
        });
        request=request.header("Accept-Encoding","identity").body(reqwest::Body::wrap_stream(body));
        let response=request.send();tokio::pin!(response);
        let mut timer=tokio::time::interval(Duration::from_secs(5));
        let response=loop {
            tokio::select! {
                response=&mut response=>break response.map_err(|e|e.to_string())?,
                _=timer.tick()=>if activity.lock().unwrap().elapsed()>Duration::from_secs(120){return Err("Local HTTP request stalled".to_owned());}
            }
        };
        let status=response.status().as_u16();
        if streaming {
            out.send(json!({"type":"http_response_start","req_id":key,"status":status,"headers":headers_value(response.headers())})).await.map_err(|e|e.to_string())?;
            response_started=true;
            let mut chunks=response.bytes_stream();
            while let Some(bytes)=tokio::time::timeout(Duration::from_secs(120),chunks.next()).await.map_err(|_|"Local response stalled".to_owned())? {
                let bytes=bytes.map_err(|e|e.to_string())?;
                for bytes in bytes.chunks(CHUNK){out.send(json!({"type":"http_response_chunk","req_id":key,"body_b64":B64.encode(bytes)})).await.map_err(|e|e.to_string())?;}
            }
            out.send(json!({"type":"http_response_end","req_id":key})).await.map_err(|e|e.to_string())?;
        } else {
            let headers:HashMap<_,_>=header_pairs(&headers_value(response.headers())).into_iter().collect();
            let mut buffer=Vec::new();let mut chunks=response.bytes_stream();
            while let Some(bytes)=chunks.next().await {let bytes=bytes.map_err(|e|e.to_string())?;if buffer.len()+bytes.len()>V1_LIMIT{return Err("Legacy response too large; upgrade relay".to_owned());}buffer.extend_from_slice(&bytes);}
            out.send(json!({"type":"http_response","req_id":key,"status":status,"headers":headers,"body_b64":B64.encode(buffer)})).await.map_err(|e|e.to_string())?;
        }
        Ok::<_,String>(())
    }.await;
    if let Err(error) = result {
        if !response_started {
            let _ = out.send(error_payload(key, 502, &error)).await;
        }
        let _ = out
            .send(json!({"type":"http_response_end","req_id":key,"error":error}))
            .await;
    }
}
async fn forward_websocket(
    local_addr: SocketAddr,
    data: Value,
    mut input: mpsc::Receiver<ClientMessage>,
    out: Wire,
    binary_ws: bool,
    input_flow_control: bool,
    mut credits: Option<mpsc::Receiver<()>>,
) {
    let key = text_field(&data, "tunnel_id");
    let result=async {
        let path=text_field(&data,"path");
        if !path.starts_with("/ws/"){return Err("Invalid local WebSocket path".to_owned());}
        let mut request=format!("ws://{local_addr}{path}").into_client_request().map_err(|e|e.to_string())?;
        for (name,value) in header_pairs(&data["headers"]) {
            // Handshake headers are generated locally. Auth, cookies and selected
            // subprotocol are the browser's original values.
            if name.to_ascii_lowercase().starts_with("sec-websocket-"){continue;}
            let Some(value)=manager_header(&name,&value,None)else{continue;};
            let value=if name.eq_ignore_ascii_case("origin"){format!("http://{local_addr}")}else{value};
            if let (Ok(name),Ok(value))=(HeaderName::try_from(name),HeaderValue::from_bytes(value.as_bytes())){request.headers_mut().insert(name,value);}
        }
        let (mut socket,_)=tokio::time::timeout(Duration::from_secs(8),connect_async_with_config(request,Some(websocket_config()),true)).await.map_err(|_|"Local WS timeout".to_owned())?.map_err(|e|e.to_string())?;
        out.send(json!({"type":"ws_open_ack","tunnel_id":key,"ok":true})).await.map_err(|e|e.to_string())?;
        let mut pending = VecDeque::new();
        let mut pending_bytes = 0usize;
        loop {
            let credit_deadline = pending.front().map_or_else(tokio::time::Instant::now,
                |(sent, _)| *sent) + REQUEST_TIMEOUT * 2;
            tokio::select! {
                message=input.recv()=>match message{Some(message)=>{
                    socket.send(message).await.map_err(|e|e.to_string())?;
                    if input_flow_control {out.send(json!({"type":"ws_input_ack","tunnel_id":key})).await?;}
                },None=>break},
                credit=async {credits.as_mut().unwrap().recv().await},if !pending.is_empty()=>{
                    if credit.is_none(){break;}
                    if let Some((_, bytes)) = pending.pop_front() { pending_bytes -= bytes; }
                },
                _=tokio::time::sleep_until(credit_deadline),if !pending.is_empty()=>return Err("Forwarded WebSocket receiver stalled".to_owned()),
                message=socket.next(),if credits.is_none() || (pending.len() < WS_FORWARD_WINDOW && pending_bytes < WS_FORWARD_BYTES)=>match message{
                    Some(Ok(ClientMessage::Text(t)))=>{
                        // Preserve text for JSON capabilities, shell ownership/ACKs,
                        // desktop format metadata and metrics. Binary negotiation
                        // does not change the application WebSocket message type.
                        out.send(json!({"type":"ws_data","tunnel_id":key,"kind":"text","text":t.as_str()})).await?;
                        if credits.is_some() {
                            pending.push_back((tokio::time::Instant::now(), t.len()));
                            pending_bytes += t.len();
                        }
                    },
                    Some(Ok(ClientMessage::Binary(b)))=>{
                        if binary_ws {
                            out.send_message(Message::Binary(encode_binary_frame(key,&b))).await?;
                        } else {
                            out.send(json!({"type":"ws_data","tunnel_id":key,"kind":"binary","body_b64":B64.encode(&b)})).await?;
                        }
                        if credits.is_some() {
                            pending.push_back((tokio::time::Instant::now(), b.len()));
                            pending_bytes += b.len();
                        }
                    },
                    Some(Ok(ClientMessage::Ping(_)|ClientMessage::Pong(_)))=>{},
                    _=>break,
                }
            }
        }
        let _=socket.close(None).await;
        Ok::<_,String>(())
    }.await;
    if let Err(error) = result {
        let _ = out
            .send(json!({"type":"ws_open_ack","tunnel_id":key,"ok":false,"error":error}))
            .await;
    }
    let _ = out.send(json!({"type":"ws_closed","tunnel_id":key})).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn admin_test_state() -> Shared {
        Arc::new(Relay {
            inner: Mutex::new(Inner::default()),
            limits: RelayLimits::default(),
            state_path: PathBuf::new(),
            admin_root: PathBuf::new(),
            admin_hash: Mutex::new(Some(
                "pbkdf2:sha256:1$salt$120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
                    .to_owned(),
            )),
            admin_sessions: Mutex::new(HashMap::new()),
            admin_attempts: crate::auth::AttemptLimiter::default(),
            admin_crypto: Arc::new(Semaphore::new(1)),
            token: None,
            access_token: None,
            register_order: Mutex::new(Vec::new()),
            started: Instant::now(),
            listen_port: std::sync::OnceLock::new(),
            https: false,
            public_ip: Mutex::new(None),
        })
    }

    async fn admin_test_server(state: Shared, peer: SocketAddr) -> (String, AbortOnDrop) {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        // Mirror transport::serve: this outer layer must reach the full router
        // unchanged, rather than being replaced by a loopback fallback inside it.
        let app = state_router(state).layer(Extension(ConnectInfo(peer)));
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (
            format!("http://{address}"),
            AbortOnDrop(server.abort_handle()),
        )
    }

    async fn admin_test_login(
        client: &reqwest::Client,
        base: &str,
        password: &str,
    ) -> reqwest::Response {
        client
            .post(format!("{base}/api/admin/login"))
            .header(header::ORIGIN, base)
            .json(&json!({"password":password}))
            .send()
            .await
            .unwrap()
    }

    type TestControl = tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >;

    fn control_test_state(
        controls: usize,
        awaiting_hello: usize,
        hello_timeout: Duration,
        retained_clients: usize,
    ) -> Shared {
        let mut state = admin_test_state();
        Arc::get_mut(&mut state).unwrap().limits =
            RelayLimits::new(controls, awaiting_hello, hello_timeout, retained_clients);
        state
    }

    fn control_test_url(base: &str) -> String {
        format!("ws{}/winmng/ws", base.strip_prefix("http").unwrap())
    }

    async fn wait_control_permits(state: &Shared, controls: usize, awaiting_hello: usize) {
        tokio::time::timeout(Duration::from_secs(3), async {
            while state.limits.controls.available_permits() != controls
                || state.limits.awaiting_hello.available_permits() != awaiting_hello
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("Control connection/hello permits were not released");
    }

    async fn send_control_hello(socket: &mut TestControl, id: &str) {
        socket
            .send(ClientMessage::Text(
                json!({"type":"hello","id":id,"token":"registration-token"})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
    }

    async fn expect_control_ack(socket: &mut TestControl, id: &str) {
        let message = tokio::time::timeout(Duration::from_secs(3), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let ClientMessage::Text(message) = message else {
            panic!("Expected a hello acknowledgement");
        };
        let message: Value = serde_json::from_str(&message).unwrap();
        assert_eq!(message["type"], "hello_ack");
        assert_eq!(message["id"], id);
    }

    async fn expect_control_closed(socket: &mut TestControl) {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                match socket.next().await {
                    None | Some(Err(_)) | Some(Ok(ClientMessage::Close(_))) => break,
                    _ => {}
                }
            }
        })
        .await
        .expect("Rejected control connection stayed open");
    }

    #[tokio::test]
    async fn control_admission_bounds_both_pools_and_releases_on_cancellation() {
        let defaults = RelayLimits::default();
        assert_eq!(defaults.controls.available_permits(), 2056);
        assert_eq!(defaults.awaiting_hello.available_permits(), 8);
        assert_eq!(defaults.retained_clients, 8192);
        assert_eq!(defaults.hello_timeout, Duration::from_secs(10));
        let limits = RelayLimits::new(2, 1, HELLO_TIMEOUT, 2);
        let mut first = limits.try_admit_control().unwrap();
        assert!(limits.try_admit_control().is_none());
        assert_eq!(
            limits.controls.available_permits(),
            1,
            "Roll back partial admission"
        );
        first.received_hello();
        assert_eq!(limits.awaiting_hello.available_permits(), 1);
        let second = limits.try_admit_control().unwrap();
        assert!(limits.try_admit_control().is_none());
        let writer_connection = first.connection.clone();
        drop(first);
        assert_eq!(
            limits.controls.available_permits(),
            0,
            "The writer still owns its socket"
        );
        drop(writer_connection);
        assert_eq!(limits.controls.available_permits(), 1);
        let task = tokio::spawn(async move {
            let _admission = second;
            std::future::pending::<()>().await;
        });
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!(limits.controls.available_permits(), 2);
        assert_eq!(limits.awaiting_hello.available_permits(), 1);
    }

    #[tokio::test]
    async fn control_socket_permits_cover_registered_lifetime_and_early_exits() {
        let mut state = control_test_state(2, 1, Duration::from_secs(2), 4);
        Arc::get_mut(&mut state).unwrap().token = Some("registration-token".to_owned());
        let (base, _server) =
            admin_test_server(state.clone(), "198.51.100.20:40000".parse().unwrap()).await;
        let url = control_test_url(&base);
        let (mut awaiting, _) = connect_async(&url).await.unwrap();
        wait_control_permits(&state, 1, 0).await;
        let rejected = connect_async(&url).await.unwrap_err();
        assert!(
            matches!(rejected, tokio_tungstenite::tungstenite::Error::Http(response)
            if response.status() == StatusCode::TOO_MANY_REQUESTS)
        );
        assert_eq!(state.limits.controls.available_permits(), 1);
        awaiting.close(None).await.unwrap();
        wait_control_permits(&state, 2, 1).await;
        for message in [
            ClientMessage::Text(
                json!({"type":"hello","id":"control01","token":"wrong"})
                    .to_string()
                    .into(),
            ),
            ClientMessage::Text(
                json!({"type":"hello","id":"../bad-id","token":"registration-token"})
                    .to_string()
                    .into(),
            ),
            ClientMessage::Text("x".repeat(HELLO_JSON_LIMIT + 1).into()),
            ClientMessage::Binary(Bytes::from_static(b"not a hello")),
        ] {
            let (mut socket, _) = connect_async(&url).await.unwrap();
            socket.send(message).await.unwrap();
            expect_control_closed(&mut socket).await;
            wait_control_permits(&state, 2, 1).await;
        }
        let (mut first, _) = connect_async(&url).await.unwrap();
        send_control_hello(&mut first, "control01").await;
        expect_control_ack(&mut first, "control01").await;
        wait_control_permits(&state, 1, 1).await;
        let (mut collision, _) = connect_async(&url).await.unwrap();
        send_control_hello(&mut collision, "control01").await;
        expect_control_closed(&mut collision).await;
        wait_control_permits(&state, 1, 1).await;
        assert!(state.inner.lock().unwrap().live.contains_key("control01"));
        let (mut second, _) = connect_async(&url).await.unwrap();
        send_control_hello(&mut second, "control02").await;
        expect_control_ack(&mut second, "control02").await;
        wait_control_permits(&state, 0, 1).await;
        let rejected = connect_async(&url).await.unwrap_err();
        assert!(
            matches!(rejected, tokio_tungstenite::tungstenite::Error::Http(response)
            if response.status() == StatusCode::TOO_MANY_REQUESTS)
        );
        assert_eq!(state.inner.lock().unwrap().live.len(), 2);
        // The hello-only JSON bound must not affect registered control traffic.
        first
            .send(ClientMessage::Text(
                json!({"type":"unknown","padding":"x".repeat(HELLO_JSON_LIMIT)})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        first
            .send(ClientMessage::Text(json!({"type":"hb"}).to_string().into()))
            .await
            .unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(3), first.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(reply, ClientMessage::Text(text) if text.contains("hb_ack")));
        second.close(None).await.unwrap();
        wait_control_permits(&state, 1, 1).await;
        first.close(None).await.unwrap();
        wait_control_permits(&state, 2, 1).await;
        assert!(state.inner.lock().unwrap().live.is_empty());
    }

    #[tokio::test]
    async fn control_hello_deadline_is_absolute_despite_pings_and_unknown_messages() {
        let state = control_test_state(1, 1, Duration::from_millis(300), 2);
        let (base, _server) =
            admin_test_server(state.clone(), "198.51.100.21:40000".parse().unwrap()).await;
        let (mut socket, _) = connect_async(control_test_url(&base)).await.unwrap();
        socket
            .send(ClientMessage::Ping(Bytes::new()))
            .await
            .unwrap();
        socket
            .send(ClientMessage::Text("{\"type\":\"unknown\"}".into()))
            .await
            .unwrap();
        let mut interval = tokio::time::interval(Duration::from_millis(10));
        let mut ping = true;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                tokio::select! {
                    message=socket.next()=>match message {
                        None | Some(Err(_)) | Some(Ok(ClientMessage::Close(_)))=>break,
                        _=>{},
                    },
                    _=interval.tick()=>{
                        let message = if ping {
                            ClientMessage::Ping(Bytes::new())
                        } else {
                            ClientMessage::Text("{\"type\":\"unknown\"}".into())
                        };
                        if socket.send(message).await.is_err() {
                            break;
                        }
                        ping = !ping;
                    },
                }
            }
        })
        .await
        .expect("Traffic extended the absolute hello deadline");
        wait_control_permits(&state, 1, 1).await;
        assert!(state.inner.lock().unwrap().records.is_empty());
    }

    #[tokio::test]
    async fn control_hello_accepts_a_maximum_escaped_registration_token_without_new_headers() {
        let mut state = control_test_state(1, 1, Duration::from_secs(2), 2);
        let token = "\u{1}".repeat(4096);
        Arc::get_mut(&mut state).unwrap().token = Some(token.clone());
        let (base, _server) =
            admin_test_server(state.clone(), "198.51.100.26:40000".parse().unwrap()).await;
        let (mut socket, _) = connect_async(control_test_url(&base)).await.unwrap();
        let hello = json!({"type":"hello","id":"control01","token":token}).to_string();
        assert!(hello.len() > 16 * 1024);
        assert!(hello.len() <= HELLO_JSON_LIMIT);
        socket
            .send(ClientMessage::Text(hello.into()))
            .await
            .unwrap();
        expect_control_ack(&mut socket, "control01").await;
        socket.close(None).await.unwrap();
        wait_control_permits(&state, 1, 1).await;
    }

    #[tokio::test]
    async fn control_registration_keeps_the_existing_live_client_limit() {
        let state = control_test_state(1, 1, Duration::from_secs(2), MAX_RETAINED_CLIENTS);
        let (wire, _receiver) = Wire::channel(1);
        {
            let mut inner = state.inner.lock().unwrap();
            for n in 0..MAX_CLIENTS {
                inner.live.insert(
                    format!("client{n:04}"),
                    Live {
                        generation: "existing".to_owned(),
                        tx: wire.clone(),
                        last_seen: Instant::now(),
                        streaming: false,
                        binary_ws: false,
                        ws_flow_control: false,
                        ws_input_flow_control: false,
                        peer_ip: None,
                        connect_ms: None,
                        rtt_ms: None,
                    },
                );
            }
        }
        let (base, _server) =
            admin_test_server(state.clone(), "198.51.100.27:40000".parse().unwrap()).await;
        let (mut socket, _) = connect_async(control_test_url(&base)).await.unwrap();
        send_control_hello(&mut socket, "new_id00").await;
        expect_control_closed(&mut socket).await;
        wait_control_permits(&state, 1, 1).await;
        let inner = state.inner.lock().unwrap();
        assert_eq!(inner.live.len(), MAX_CLIENTS);
        assert!(inner.records.is_empty());
    }

    #[tokio::test]
    async fn control_stagger_allows_valid_hello_past_deadline_and_releases_on_close() {
        let state = control_test_state(1, 1, Duration::from_millis(300), 2);
        *state.register_order.lock().unwrap() = vec!["held0001".to_owned(), "held0002".to_owned()];
        let (base, _server) =
            admin_test_server(state.clone(), "198.51.100.22:40000".parse().unwrap()).await;
        let url = control_test_url(&base);
        let (mut socket, _) = connect_async(&url).await.unwrap();
        send_control_hello(&mut socket, "control01").await;
        expect_control_ack(&mut socket, "control01").await;
        wait_control_permits(&state, 0, 1).await;
        socket.close(None).await.unwrap();
        wait_control_permits(&state, 1, 1).await;
        // Force a six-second stagger, then close without waiting for it.
        *state.register_order.lock().unwrap() = (0..20).map(|n| format!("held{n:04}")).collect();
        let (mut socket, _) = connect_async(&url).await.unwrap();
        send_control_hello(&mut socket, "control02").await;
        wait_control_permits(&state, 0, 1).await;
        socket.close(None).await.unwrap();
        wait_control_permits(&state, 1, 1).await;
        assert!(
            !state
                .inner
                .lock()
                .unwrap()
                .records
                .contains_key("control02")
        );
        assert!(
            !state
                .register_order
                .lock()
                .unwrap()
                .iter()
                .any(|id| id == "control02")
        );
    }

    #[tokio::test]
    async fn cancelling_registered_control_cleans_live_state_and_releases_socket_permit() {
        let state = control_test_state(1, 1, Duration::from_secs(2), 2);
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let (abort_tx, abort_rx) = oneshot::channel();
        let abort_tx = Arc::new(Mutex::new(Some(abort_tx)));
        let handler_state = state.clone();
        let app = Router::new().route(
            "/winmng/ws",
            get(move |ws: WebSocketUpgrade| {
                let state = handler_state.clone();
                let abort_tx = abort_tx.clone();
                async move {
                    let admission = state.limits.try_admit_control().unwrap();
                    ws.on_upgrade(move |socket| async move {
                        let task = tokio::spawn(control(socket, state, None, admission));
                        let _guard = AbortOnDrop(task.abort_handle());
                        abort_tx
                            .lock()
                            .unwrap()
                            .take()
                            .unwrap()
                            .send(task.abort_handle())
                            .unwrap();
                        let _ = task.await;
                    })
                }
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let _server_guard = AbortOnDrop(server.abort_handle());
        let (mut socket, _) = connect_async(format!("ws://{address}/winmng/ws"))
            .await
            .unwrap();
        send_control_hello(&mut socket, "control01").await;
        expect_control_ack(&mut socket, "control01").await;
        abort_rx.await.unwrap().abort();
        wait_control_permits(&state, 1, 1).await;
        expect_control_closed(&mut socket).await;
        let inner = state.inner.lock().unwrap();
        assert!(inner.live.is_empty());
        assert_eq!(inner.records["control01"]["online"], false);
        assert!(state.register_order.lock().unwrap().is_empty());
    }

    #[test]
    fn retained_record_cap_preserves_old_ids_and_waits_for_ordinary_expiry() {
        let now = 1_800_000_000;
        let mut inner = Inner::default();
        for n in 0..4 {
            let id = format!("client{n:02}");
            inner.records.insert(
                id.clone(),
                json!({"id":id,"last_seen":now,"userdata":{"keep":n}}),
            );
        }
        let before = inner.records.clone();
        assert!(may_retain_client(&inner, "client00", 3));
        assert!(!may_retain_client(&inner, "new_id00", 3));
        assert_eq!(
            inner.records, before,
            "Never truncate an older over-cap table"
        );
        inner.records.get_mut("client02").unwrap()["last_seen"] =
            json!(now - OFFLINE_RETENTION.as_secs());
        assert!(!may_retain_client(&inner, "new_id00", 3));
        assert_eq!(
            inner.records.len(),
            4,
            "Admission itself never deletes records"
        );
        assert_eq!(remove_expired(&mut inner, now), 1);
        assert!(!may_retain_client(&inner, "new_id00", 3));
        assert_eq!(inner.records.len(), 3, "At capacity still rejects new IDs");
        inner.records.get_mut("client03").unwrap()["last_seen"] =
            json!(now - OFFLINE_RETENTION.as_secs());
        assert!(!may_retain_client(&inner, "new_id00", 3));
        assert_eq!(remove_expired(&mut inner, now), 1);
        assert!(may_retain_client(&inner, "new_id00", 3));
        assert_eq!(inner.records.len(), 2);
        for id in ["client00", "client01"] {
            assert_eq!(inner.records[id], before[id]);
        }
    }

    #[tokio::test]
    async fn control_retained_cap_keeps_old_ids_readable_and_reconnectable_until_expiry() {
        let state = control_test_state(2, 1, Duration::from_secs(2), 2);
        let now = crate::now() as u64;
        for id in ["client00", "client01", "client02"] {
            state.inner.lock().unwrap().records.insert(
                id.to_owned(),
                json!({"id":id,"last_seen":now,"first_seen":123,"userdata":{"keep":true}}),
            );
        }
        let (base, _server) =
            admin_test_server(state.clone(), "198.51.100.23:40000".parse().unwrap()).await;
        let data: Value = reqwest::get(format!("{base}/api/clients"))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(data["clients"].as_array().unwrap().len(), 3);
        let url = control_test_url(&base);
        let (mut unknown, _) = connect_async(&url).await.unwrap();
        send_control_hello(&mut unknown, "new_id00").await;
        expect_control_closed(&mut unknown).await;
        wait_control_permits(&state, 2, 1).await;
        assert_eq!(state.inner.lock().unwrap().records.len(), 3);
        let (mut old, _) = connect_async(&url).await.unwrap();
        send_control_hello(&mut old, "client00").await;
        expect_control_ack(&mut old, "client00").await;
        {
            let inner = state.inner.lock().unwrap();
            assert_eq!(inner.records.len(), 3);
            assert_eq!(inner.records["client00"]["first_seen"], 123);
            assert_eq!(inner.records["client00"]["userdata"]["keep"], true);
        }
        old.close(None).await.unwrap();
        wait_control_permits(&state, 2, 1).await;
        {
            let mut inner = state.inner.lock().unwrap();
            for id in ["client01", "client02"] {
                inner.records.get_mut(id).unwrap()["last_seen"] =
                    json!(now - OFFLINE_RETENTION.as_secs());
            }
            // Mirror the existing periodic pruner: admission does not evict.
            assert_eq!(remove_expired(&mut inner, now), 2);
        }
        let (mut new, _) = connect_async(&url).await.unwrap();
        send_control_hello(&mut new, "new_id00").await;
        expect_control_ack(&mut new, "new_id00").await;
        {
            let inner = state.inner.lock().unwrap();
            assert_eq!(inner.records.len(), 2);
            assert!(inner.records.contains_key("new_id00"));
            assert_eq!(inner.records["client00"]["userdata"]["keep"], true);
        }
        new.close(None).await.unwrap();
        wait_control_permits(&state, 2, 1).await;
    }

    #[tokio::test]
    async fn control_retained_cap_is_rechecked_after_registration_stagger() {
        let state = control_test_state(2, 2, Duration::from_secs(2), 1);
        *state.register_order.lock().unwrap() = (0..3).map(|n| format!("held{n:04}")).collect();
        let (base, _server) =
            admin_test_server(state.clone(), "198.51.100.24:40000".parse().unwrap()).await;
        let url = control_test_url(&base);
        let (mut first, _) = connect_async(&url).await.unwrap();
        let (mut second, _) = connect_async(&url).await.unwrap();
        send_control_hello(&mut first, "client00").await;
        wait_control_permits(&state, 0, 1).await;
        send_control_hello(&mut second, "client01").await;
        wait_control_permits(&state, 0, 2).await;
        expect_control_ack(&mut first, "client00").await;
        expect_control_closed(&mut second).await;
        wait_control_permits(&state, 1, 2).await;
        assert_eq!(state.inner.lock().unwrap().records.len(), 1);
        assert!(state.inner.lock().unwrap().records.contains_key("client00"));
        first.close(None).await.unwrap();
        wait_control_permits(&state, 2, 2).await;
    }

    #[tokio::test]
    async fn relay_owned_responses_are_no_store_nosniff_and_same_origin() {
        let state = admin_test_state();
        *state.public_ip.lock().unwrap() = Some((Instant::now(), None));
        let (base, _server) =
            admin_test_server(state, "198.51.100.25:40000".parse().unwrap()).await;
        let client = reqwest::Client::new();
        for (path, status) in [
            ("/", StatusCode::OK),
            ("/settings", StatusCode::OK),
            ("/admin", StatusCode::OK),
            ("/static/public.js", StatusCode::OK),
            ("/api/clients", StatusCode::OK),
            ("/api/stats", StatusCode::OK),
            ("/api/admin/settings", StatusCode::UNAUTHORIZED),
            ("/api/admin/log", StatusCode::UNAUTHORIZED),
            ("/api/admin/login", StatusCode::METHOD_NOT_ALLOWED),
            ("/winmng/ws", StatusCode::BAD_REQUEST),
            ("/static/missing.js", StatusCode::NOT_FOUND),
            ("/api/missing", StatusCode::NOT_FOUND),
        ] {
            let response = client.get(format!("{base}{path}")).send().await.unwrap();
            assert_eq!(response.status(), status, "{path}");
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                "no-store",
                "{path}"
            );
            assert_eq!(
                response.headers()[header::X_CONTENT_TYPE_OPTIONS],
                "nosniff",
                "{path}"
            );
            assert_eq!(
                response.headers()[header::REFERRER_POLICY],
                "same-origin",
                "{path}"
            );
            assert!(
                !response
                    .headers()
                    .contains_key(header::CONTENT_SECURITY_POLICY)
            );
        }
        let rejected_login = admin_test_login(&client, &base, "wrong").await;
        assert_eq!(rejected_login.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(rejected_login.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            rejected_login.headers()[header::X_CONTENT_TYPE_OPTIONS],
            "nosniff"
        );
        assert_eq!(
            rejected_login.headers()[header::REFERRER_POLICY],
            "same-origin"
        );
    }

    #[tokio::test]
    async fn relay_response_hardening_preserves_explicit_static_cache_validators() {
        let response = (
            StatusCode::NOT_MODIFIED,
            [
                (
                    header::CACHE_CONTROL,
                    "public, max-age=300, must-revalidate",
                ),
                (header::ETAG, "\"static-v1\""),
                (header::LAST_MODIFIED, "Wed, 23 Dec 2026 00:00:00 GMT"),
                (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            ],
            "",
        )
            .into_response();
        let response = relay_response_headers(response).await;
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "public, max-age=300, must-revalidate"
        );
        assert_eq!(response.headers()[header::ETAG], "\"static-v1\"");
        assert_eq!(
            response.headers()[header::LAST_MODIFIED],
            "Wed, 23 Dec 2026 00:00:00 GMT"
        );
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );
    }

    #[tokio::test]
    async fn admin_login_full_router_preserves_peer_and_locks_after_five_failures() {
        let state = admin_test_state();
        let peer: SocketAddr = "198.51.100.10:40000".parse().unwrap();
        let other: SocketAddr = "198.51.100.11:40000".parse().unwrap();
        let (base, _server) = admin_test_server(state.clone(), peer).await;
        let (other_base, _other_server) = admin_test_server(state.clone(), other).await;
        let client = reqwest::Client::new();
        for failure in 1..=4 {
            let response = client
                .post(format!("{base}/api/admin/login"))
                .header(header::ORIGIN, &base)
                .header("x-forwarded-for", format!("203.0.113.{failure}"))
                .json(&json!({"password":"wrong"}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            assert!(!response.headers().contains_key(header::RETRY_AFTER));
        }
        let response = admin_test_login(&client, &base, "wrong").await;
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[header::RETRY_AFTER], "120");
        let locked: Value = response.json().await.unwrap();
        assert_eq!(locked["locked"], true);
        assert_eq!(locked["retry_after"], 120);
        assert_eq!(locked["error"], crate::auth::LOGIN_LOCKED_MESSAGE);
        let before = state.admin_attempts.retry_after(peer.ip()).unwrap();
        assert!(state.admin_attempts.retry_after(other.ip()).is_none());
        assert!(
            state
                .admin_attempts
                .retry_after(IpAddr::V4(Ipv4Addr::LOCALHOST))
                .is_none()
        );
        assert_eq!(
            client
                .get(format!("{base}/admin"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK,
            "Refreshing the public admin page must not clear its login lock"
        );
        let permit = state.admin_crypto.clone().acquire_owned().await.unwrap();
        let response = admin_test_login(&client, &base, "password").await;
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(!response.headers().contains_key(header::SET_COOKIE));
        assert_eq!(response.json::<Value>().await.unwrap()["locked"], true);
        drop(permit);
        assert!(state.admin_attempts.retry_after(peer.ip()).unwrap() <= before);
        assert!(state.admin_sessions.lock().unwrap().is_empty());
        let other_login = admin_test_login(&client, &other_base, "password").await;
        assert_eq!(other_login.status(), StatusCode::OK);
        assert!(other_login.headers().contains_key(header::SET_COOKIE));
        assert!(state.admin_attempts.retry_after(peer.ip()).is_some());
    }

    #[tokio::test]
    async fn admin_login_success_resets_failures_before_another_five_attempts() {
        let state = admin_test_state();
        let peer = "198.51.100.12:40000".parse().unwrap();
        let (base, _server) = admin_test_server(state, peer).await;
        let client = reqwest::Client::new();
        for _ in 0..4 {
            assert_eq!(
                admin_test_login(&client, &base, "wrong").await.status(),
                StatusCode::UNAUTHORIZED
            );
        }
        let response = admin_test_login(&client, &base, "password").await;
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
        assert!(cookie.starts_with("svtwinmng_admin="));
        assert!(cookie.contains("HttpOnly; SameSite=Strict"));
        for _ in 0..4 {
            assert_eq!(
                admin_test_login(&client, &base, "wrong").await.status(),
                StatusCode::UNAUTHORIZED,
                "A successful password verification must reset prior failures"
            );
        }
        assert_eq!(
            admin_test_login(&client, &base, "wrong").await.status(),
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    #[tokio::test]
    async fn admin_https_cookies_are_secure_even_without_an_origin_header() {
        let mut state = admin_test_state();
        Arc::get_mut(&mut state).unwrap().https = true;
        let (base, _server) =
            admin_test_server(state, "198.51.100.15:40000".parse().unwrap()).await;
        let client = reqwest::Client::new();
        let response = client
            .post(format!("{base}/api/admin/login"))
            .json(&json!({"password":"password"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
        assert!(cookie.ends_with("; Secure"));
        let logout = client
            .post(format!("{base}/api/admin/logout"))
            .header(header::COOKIE, cookie.split(';').next().unwrap())
            .send()
            .await
            .unwrap();
        assert_eq!(logout.status(), StatusCode::OK);
        assert!(
            logout.headers()[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .ends_with("; Secure")
        );
    }

    #[tokio::test]
    async fn admin_login_allows_escaped_4096_byte_passwords_but_bounds_password_and_json() {
        let state = admin_test_state();
        let (base, _server) =
            admin_test_server(state, "198.51.100.16:40000".parse().unwrap()).await;
        let client = reqwest::Client::new();
        for password in ["\"\\".repeat(2048), "\0".repeat(4096)] {
            assert_eq!(password.len(), 4096);
            let encoded = serde_json::to_vec(&json!({"password":password})).unwrap();
            assert!(encoded.len() > 8 * 1024);
            assert!(encoded.len() <= ADMIN_LOGIN_BODY_LIMIT);
            let response = client
                .post(format!("{base}/api/admin/login"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(encoded)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        assert_eq!(
            admin_test_login(&client, &base, &"\0".repeat(4097))
                .await
                .status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        let oversized_json = client
            .post(format!("{base}/api/admin/login"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(format!(
                "{}{}",
                json!({"password":"wrong"}),
                " ".repeat(ADMIN_LOGIN_BODY_LIMIT)
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(oversized_json.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn admin_login_busy_and_rejected_requests_do_not_consume_password_tries() {
        let state = admin_test_state();
        let peer: SocketAddr = "198.51.100.13:40000".parse().unwrap();
        let (base, _server) = admin_test_server(state.clone(), peer).await;
        let client = reqwest::Client::new();
        let permit = state.admin_crypto.clone().acquire_owned().await.unwrap();
        for _ in 0..6 {
            let response = admin_test_login(&client, &base, "wrong").await;
            assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            assert!(!response.headers().contains_key(header::RETRY_AFTER));
            assert!(
                response
                    .json::<Value>()
                    .await
                    .unwrap()
                    .get("locked")
                    .is_none()
            );
        }
        drop(permit);
        let rejected = client
            .post(format!("{base}/api/admin/login"))
            .header(header::ORIGIN, "https://other.example")
            .header(header::CONTENT_TYPE, "application/json")
            .body("{invalid")
            .send()
            .await
            .unwrap();
        assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
        let malformed = client
            .post(format!("{base}/api/admin/login"))
            .header(header::CONTENT_TYPE, "application/json")
            .body("{invalid")
            .send()
            .await
            .unwrap();
        assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
        let oversized = client
            .post(format!("{base}/api/admin/login"))
            .json(&json!({"password":"x".repeat(9 * 1024)}))
            .send()
            .await
            .unwrap();
        assert_eq!(oversized.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert!(state.admin_attempts.retry_after(peer.ip()).is_none());
        for _ in 0..4 {
            assert_eq!(
                admin_test_login(&client, &base, "wrong").await.status(),
                StatusCode::UNAUTHORIZED
            );
        }
        let permit = state.admin_crypto.clone().acquire_owned().await.unwrap();
        let busy_correct = admin_test_login(&client, &base, "password").await;
        assert_eq!(busy_correct.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(!busy_correct.headers().contains_key(header::RETRY_AFTER));
        drop(permit);
        assert_eq!(
            admin_test_login(&client, &base, "wrong").await.status(),
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    #[tokio::test]
    async fn admin_settings_authenticates_before_body_and_limits_json_to_sixteen_kib() {
        let state = admin_test_state();
        state
            .admin_sessions
            .lock()
            .unwrap()
            .insert("admin-session".to_owned(), Instant::now());
        // An unauthenticated request must not poll even a never-ending body.
        let unread_body = Body::from_stream(stream::pending::<Result<Bytes, io::Error>>());
        let response = tokio::time::timeout(
            Duration::from_secs(1),
            save_admin_settings(
                State(state.clone()),
                Request::builder()
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(unread_body)
                    .unwrap(),
            ),
        )
        .await
        .expect("Unauthenticated settings requests must return without reading their body");
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let (base, _server) =
            admin_test_server(state, "198.51.100.14:40000".parse().unwrap()).await;
        let client = reqwest::Client::new();
        let request = || {
            client
                .put(format!("{base}/api/admin/settings"))
                .header(header::CONTENT_TYPE, "application/json")
        };
        let unauthenticated = request().body("{invalid").send().await.unwrap();
        assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
        let denied = request()
            .header(header::COOKIE, "svtwinmng_admin=admin-session")
            .header(header::ORIGIN, "https://other.example")
            .body("x".repeat(ADMIN_SETTINGS_BODY_LIMIT + 1))
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        let oversized = request()
            .header(header::COOKIE, "svtwinmng_admin=admin-session")
            .json(&json!({"http":{"protocol":"http","cert_path":"x".repeat(ADMIN_SETTINGS_BODY_LIMIT)}}))
            .send()
            .await
            .unwrap();
        assert_eq!(oversized.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let malformed = request()
            .header(header::COOKIE, "svtwinmng_admin=admin-session")
            .body("{invalid")
            .send()
            .await
            .unwrap();
        assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn slow_browser_credit_bounds_video_without_blocking_reverse_input() {
        for (binary_ws, frame_bytes, window) in [
            (true, 16, WS_FORWARD_WINDOW),
            (true, 128 * 1024, 4),
            (true, WS_FORWARD_BYTES + 1, 1),
            (true, WS_PAYLOAD_LIMIT, 1),
            (false, WS_PAYLOAD_LIMIT, 1),
        ] {
            let frame_byte = |message| match message {
                Message::Binary(bytes) => decode_binary_frame(bytes).unwrap().1[0],
                Message::Text(text) => {
                    assert!(text.len() <= WS_WIRE_LIMIT);
                    let data = serde_json::from_str(&text).unwrap();
                    let Some(Message::Binary(bytes)) = decode_browser_message(&data) else {
                        panic!("expected a forwarded binary frame");
                    };
                    bytes[0]
                }
                _ => panic!("expected a forwarded desktop frame"),
            };
            let (input_seen, saw_input) = oneshot::channel();
            let input_seen = Arc::new(Mutex::new(Some(input_seen)));
            let app = Router::new().route(
                "/ws/rdp",
                get(move |ws: WebSocketUpgrade| {
                    let input_seen = input_seen.clone();
                    async move {
                        ws.on_upgrade(move |socket| async move {
                            let (mut sink, mut source) = socket.split();
                            let writer = tokio::spawn(async move {
                                for byte in 1..=window + 1 {
                                    sink.send(Message::Binary(Bytes::from(vec![
                                        byte as u8;
                                        frame_bytes
                                    ])))
                                    .await
                                    .unwrap();
                                }
                            });
                            let _writer_guard = AbortOnDrop(writer.abort_handle());
                            while let Some(Ok(Message::Text(text))) = source.next().await {
                                if let Some(sender) = input_seen.lock().unwrap().take() {
                                    let _ = sender.send(text.to_string());
                                }
                            }
                        })
                    }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let (wire, mut output) = Wire::channel(8);
            let (input, receiver) = mpsc::channel(8);
            let (credit, credits) = mpsc::channel(WS_FORWARD_WINDOW);
            let forward = tokio::spawn(forward_websocket(
                address,
                json!({"tunnel_id":"slow_video","path":"/ws/rdp","headers":{}}),
                receiver,
                wire,
                binary_ws,
                false,
                Some(credits),
            ));
            let opened = output.recv().await.unwrap();
            assert!(matches!(opened,Message::Text(text) if text.contains("ws_open_ack")));
            for expected in 1..=window {
                let frame = tokio::time::timeout(Duration::from_secs(5), output.recv())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(frame_byte(frame), expected as u8);
            }
            assert!(
                tokio::time::timeout(Duration::from_millis(100), output.recv())
                    .await
                    .is_err(),
                "the message/byte budget prevents unbounded unacknowledged frames"
            );
            input
                .send(ClientMessage::Text("newest pointer".into()))
                .await
                .unwrap();
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(1), saw_input)
                    .await
                    .unwrap()
                    .unwrap(),
                "newest pointer",
                "video backpressure never blocks reverse input"
            );
            credit.send(()).await.unwrap();
            let frame = tokio::time::timeout(Duration::from_secs(5), output.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(frame_byte(frame), (window + 1) as u8);
            drop(input);
            tokio::time::timeout(Duration::from_secs(1), forward)
                .await
                .unwrap()
                .unwrap();
            server.abort();
            let _ = server.await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn invalid_upload_encoding_is_rejected_before_reaching_local_server() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let relay_addr = listener.local_addr().unwrap();
        let (verdict_tx, verdict_rx) = oneshot::channel();
        let verdict = Arc::new(Mutex::new(Some(verdict_tx)));
        let app=Router::new().route("/winmng/ws",get(move|ws:WebSocketUpgrade|{
            let verdict=verdict.clone();async move{ws.on_upgrade(move|mut ws|async move{
                let _=ws.recv().await;
                ws.send(Message::Text(json!({"type":"hello_ack","stream":true}).to_string().into())).await.unwrap();
                ws.send(Message::Text(json!({"type":"http_request","req_id":"bad-body","method":"POST","path":"/api/files/upload","body_b64":"invalid%%%"}).to_string().into())).await.unwrap();
                while let Some(Ok(Message::Text(text)))=ws.recv().await {
                    let message:Value=serde_json::from_str(&text).unwrap();
                    if message["type"]=="http_response"&&message["req_id"]=="bad-body"{
                        if let Some(tx)=verdict.lock().unwrap().take(){let _=tx.send(message["status"].as_u64().unwrap());}
                        break;
                    }
                }
            })}
        }));
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let forward = tokio::spawn(async move {
            client_connection(
                &format!("ws://{relay_addr}/winmng/ws"),
                "client",
                "127.0.0.1:1".parse().unwrap(),
                reqwest::Client::new(),
            )
            .await
        });
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(3), verdict_rx)
                .await
                .unwrap()
                .unwrap(),
            400
        );
        forward.abort();
        let _ = forward.await;
        server.abort();
    }
    #[test]
    fn observed_ip_trusts_forwarded_headers_only_from_loopback() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("203.0.113.5, 10.0.0.1"),
        );
        let remote: SocketAddr = "198.51.100.9:5000".parse().unwrap();
        let local: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        // A remote peer cannot spoof its observed address with a header.
        assert_eq!(
            observed_ip(&headers, Some(remote)),
            Some("198.51.100.9".parse().unwrap())
        );
        // A local proxy is trusted, and the first forwarded hop wins.
        assert_eq!(
            observed_ip(&headers, Some(local)),
            Some("203.0.113.5".parse().unwrap())
        );
        // X-Real-IP is the fallback when X-Forwarded-For is absent.
        let mut real = HeaderMap::new();
        real.insert("x-real-ip", HeaderValue::from_static("203.0.113.7"));
        assert_eq!(
            observed_ip(&real, Some(local)),
            Some("203.0.113.7".parse().unwrap())
        );
        assert_eq!(observed_ip(&real, Some(remote)), Some(remote.ip()));
        // A malformed header is ignored rather than shown.
        let mut junk = HeaderMap::new();
        junk.insert("x-forwarded-for", HeaderValue::from_static("<script>"));
        assert_eq!(observed_ip(&junk, Some(local)), Some(local.ip()));
        assert_eq!(observed_ip(&HeaderMap::new(), None), None);
    }
    #[test]
    fn ipv6_addresses_are_bracketed_for_urls() {
        assert_eq!(host_text("192.168.1.2".parse().unwrap()), "192.168.1.2");
        assert_eq!(host_text("::1".parse().unwrap()), "[::1]");
        assert_eq!(host_text("fd00::1".parse().unwrap()), "[fd00::1]");
    }
    #[test]
    fn local_bind_addresses_preserve_ipv6_and_specific_interfaces() {
        assert_eq!(
            local_endpoint("0.0.0.0:8081".parse().unwrap()).to_string(),
            "127.0.0.1:8081"
        );
        assert_eq!(
            local_endpoint("[::]:8081".parse().unwrap()).to_string(),
            "[::1]:8081"
        );
        assert_eq!(
            local_endpoint("[::1]:8081".parse().unwrap()).to_string(),
            "[::1]:8081"
        );
        assert_eq!(
            local_endpoint("192.168.1.2:8081".parse().unwrap()).to_string(),
            "192.168.1.2:8081"
        );
        let uri = format!(
            "ws://{}/ws/shell",
            local_endpoint("[::]:8081".parse().unwrap())
        );
        assert!(uri.into_client_request().is_ok());
    }
    #[test]
    fn utf8_headers_and_filenames_survive_wire_encoding() {
        let mut headers = HeaderMap::new();
        let filename = "attachment; filename=\"báo cáo tiếng Việt.txt\"";
        headers.insert(
            "content-disposition",
            HeaderValue::from_bytes(filename.as_bytes()).unwrap(),
        );
        let pairs = header_pairs(&headers_value(&headers));
        assert_eq!(
            pairs,
            vec![("content-disposition".to_owned(), filename.to_owned())]
        );
        assert_eq!(header_pairs(&request_headers(&headers, true, None)), pairs);
        let text = "Tiếng Việt: ă â đ ê ô ơ ư 🦀";
        let encoded = encode_browser_message("test", Message::Text(text.into())).unwrap();
        assert_eq!(
            decode_browser_message(&encoded),
            Some(Message::Text(text.into()))
        );
    }

    #[test]
    fn forwarding_filters_relay_credentials_but_preserves_manager_authentication() {
        let mut headers = HeaderMap::new();
        headers.append(
            header::COOKIE,
            HeaderValue::from_static("svtwinmng_admin=relay-session"),
        );
        headers.append(
            header::COOKIE,
            HeaderValue::from_static(
                "session=manager-session; svtwinmng_admin=another-session; preference=dark",
            ),
        );
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer manager-access"),
        );
        headers.insert(
            "x-winmng-agent-token",
            HeaderValue::from_static("manager-agent"),
        );
        headers.insert(
            header::REFERER,
            HeaderValue::from_static(
                "http://relay.example/winmng/machine01/web/?token=relay-access&path=%2Ftmp",
            ),
        );
        for name in [
            "winmng-relay-token",
            "x-winmng-relay-token",
            "winmng-relay-admin-token",
            "x-winmng-relay-admin-token",
        ] {
            headers.insert(name, HeaderValue::from_static("relay-only"));
        }
        for streaming in [false, true] {
            let pairs: HashMap<_, _> =
                header_pairs(&request_headers(&headers, streaming, Some("relay-access")))
                    .into_iter()
                    .collect();
            assert_eq!(pairs["cookie"], "session=manager-session; preference=dark");
            assert_eq!(pairs["authorization"], "Bearer manager-access");
            assert_eq!(pairs["x-winmng-agent-token"], "manager-agent");
            assert_eq!(
                pairs["referer"],
                "http://relay.example/winmng/machine01/web/?path=%2Ftmp"
            );
            assert!(!pairs.keys().any(|name| relay_credential_header(name)));
            assert!(
                !pairs
                    .values()
                    .any(|value| value.contains("svtwinmng_admin"))
            );
        }
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer relay-access"),
        );
        for streaming in [false, true] {
            assert!(
                !header_pairs(&request_headers(&headers, streaming, Some("relay-access")))
                    .iter()
                    .any(|(name, _)| name == "authorization")
            );
        }
        assert_eq!(
            manager_header("Cookie", "SVTWINMNG_ADMIN=reserved; session=manager", None),
            Some("session=manager".to_owned())
        );
        assert!(manager_header("Cookie", "svtwinmng_admin=reserved", None).is_none());
        assert_eq!(
            manager_header("X-Winmng-Agent-Token", "agent-secret", None),
            Some("agent-secret".to_owned())
        );
    }

    #[test]
    fn forwarding_removes_only_the_configured_relay_query_credential() {
        let query =
            "path=%2Ftmp%2Ft%C3%AAn.txt&token=relay%2Daccess&id=qemu%2Etest&token=manager-access";
        assert_eq!(
            manager_query(Some(query), Some("relay-access")),
            Some("path=%2Ftmp%2Ft%C3%AAn.txt&id=qemu%2Etest&token=manager-access".to_owned())
        );
        assert_eq!(manager_query(Some(query), None), Some(query.to_owned()));
        assert_eq!(
            manager_query(Some("token=manager-access"), Some("relay-access")),
            Some("token=manager-access".to_owned())
        );
        assert!(manager_query(Some("token=relay-access"), Some("relay-access")).is_none());
        assert!(manager_query(None, Some("relay-access")).is_none());
    }

    #[test]
    fn manager_responses_cannot_set_the_relay_admin_cookie() {
        for cookie in [
            "svtwinmng_admin=reserved; Path=/; HttpOnly",
            " SVTWINMNG_ADMIN=reserved; Domain=relay.example; Path=/",
            "svtwinmng_admin=; Max-Age=0",
        ] {
            assert!(rewrite_cookie("machine01", cookie).is_none());
        }
        assert_eq!(
            rewrite_cookie(
                "machine01",
                "winmng_session=manager; Path=/; HttpOnly; SameSite=Lax"
            ),
            Some(
                "winmng_session=manager; HttpOnly; SameSite=Lax; Path=/winmng/machine01/"
                    .to_owned()
            )
        );
        assert!(rewrite_cookie("machine01", "svtwinmng_admin_preference=dark; Path=/").is_some());
    }
    #[test]
    fn raw_binary_tunnels_preserve_bytes_and_reject_malformed_headers() {
        let payload = Bytes::from_static(&[0, 255, 128, 1, 0, 42]);
        let encoded = encode_binary_frame("session_42", &payload);
        assert_eq!(encoded.len(), 5 + "session_42".len() + payload.len());
        assert_eq!(
            decode_binary_frame(encoded),
            Some(("session_42".into(), payload))
        );
        for bytes in [
            &b""[..],
            &b"WMB1"[..],
            &b"WMB1\x05a"[..],
            &b"WMB1\x03../"[..],
            &b"WMB1\x00"[..],
            &b"WMB0\x01a"[..],
        ] {
            assert!(decode_binary_frame(Bytes::copy_from_slice(bytes)).is_none());
        }
    }

    #[test]
    fn desktop_sized_payloads_survive_binary_and_json_tunnel_decoding() {
        // Desktop capabilities permit a complete packet up to 24 MiB. The
        // HTTP v1 body limit must not silently discard a legal desktop frame.
        let desktop_limit = 24 * 1024 * 1024;
        let oversized = Bytes::from(vec![37; desktop_limit + 1]);
        let payload = oversized.slice(..desktop_limit);
        let frame = encode_binary_frame("desktop", &payload);
        assert!(
            matches!(decode_binary_frame(frame), Some((id, bytes)) if id == "desktop" && bytes == payload),
            "a legal 24 MiB desktop packet survives WMB1 decoding"
        );
        let json = encode_browser_message("desktop", Message::Binary(payload.clone())).unwrap();
        assert!(
            matches!(decode_browser_message(&json), Some(Message::Binary(bytes)) if bytes == payload),
            "the JSON fallback accepts the same legal desktop packet"
        );
        assert!(json.to_string().len() <= websocket_config().max_message_size.unwrap());
        drop(json);
        assert!(decode_binary_frame(encode_binary_frame("desktop", &oversized)).is_none());
        let json = encode_browser_message("desktop", Message::Binary(oversized)).unwrap();
        assert!(decode_browser_message(&json).is_none());
    }

    #[test]
    fn offline_records_expire_after_eighteen_days_but_online_ones_never_do() {
        let now = 1_800_000_000u64;
        let day = 24 * 60 * 60;
        let mut inner = Inner::default();
        inner.records.insert(
            "recent".into(),
            json!({"id":"recent","last_seen":now - 17 * day}),
        );
        inner
            .records
            .insert("old".into(), json!({"id":"old","last_seen":now - 18 * day}));
        inner.records.insert(
            "ancient".into(),
            json!({"id":"ancient","last_seen":now - 400 * day}),
        );
        // An online client with a stale stored timestamp is still kept.
        inner.records.insert(
            "online".into(),
            json!({"id":"online","last_seen":now - 400 * day}),
        );
        let (wire, _) = Wire::channel(1);
        inner.live.insert(
            "online".into(),
            Live {
                generation: "g".into(),
                tx: wire,
                last_seen: Instant::now(),
                streaming: false,
                binary_ws: false,
                ws_flow_control: false,
                ws_input_flow_control: false,
                peer_ip: None,
                connect_ms: None,
                rtt_ms: None,
            },
        );
        assert_eq!(remove_expired(&mut inner, now), 2);
        let mut ids = inner.records.keys().cloned().collect::<Vec<_>>();
        ids.sort();
        assert_eq!(ids, ["online", "recent"]);
        assert_eq!(remove_expired(&mut inner, now), 0, "cleanup is idempotent");
        // A record without a timestamp is treated as already old.
        inner
            .records
            .insert("notime".into(), json!({"id":"notime"}));
        assert_eq!(remove_expired(&mut inner, now), 1);
        assert!(!inner.records.contains_key("notime"));
    }
    #[tokio::test]
    async fn clients_report_peer_ip_connect_and_heartbeat_latency() {
        let state = Arc::new(Relay {
            inner: Mutex::new(Inner::default()),
            limits: RelayLimits::default(),
            state_path: PathBuf::new(),
            admin_root: PathBuf::new(),
            admin_hash: Mutex::new(None),
            admin_sessions: Mutex::new(HashMap::new()),
            admin_attempts: crate::auth::AttemptLimiter::default(),
            admin_crypto: Arc::new(Semaphore::new(1)),
            token: None,
            access_token: None,
            register_order: Mutex::new(Vec::new()),
            started: Instant::now(),
            listen_port: std::sync::OnceLock::new(),
            https: false,
            public_ip: Mutex::new(None),
        });
        let (wire, _) = Wire::channel(1);
        {
            let mut inner = state.inner.lock().unwrap();
            inner
                .records
                .insert("machine1".into(), json!({"id":"machine1","last_seen":1,"meta":{"addr":"192.168.1.5","hostname":"box"}}));
            inner.live.insert(
                "machine1".into(),
                Live {
                    generation: "g".into(),
                    tx: wire,
                    last_seen: Instant::now(),
                    streaming: false,
                    binary_ws: false,
                    ws_flow_control: false,
                    ws_input_flow_control: false,
                    peer_ip: Some("203.0.113.9".parse().unwrap()),
                    connect_ms: Some(42),
                    rtt_ms: Some(7),
                },
            );
        }
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                state_router(state).into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let response = reqwest::get(format!("http://{address}/api/clients"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let data: Value = response.json().await.unwrap();
        server.abort();
        let client = &data["clients"][0];
        assert_eq!(client["addr"], "192.168.1.5", "own reported IP is kept");
        assert_eq!(client["public_addr"], "203.0.113.9", "observed peer IP");
        assert_eq!(client["connect_ms"], 42);
        assert_eq!(client["rtt_ms"], 7);
        assert_eq!(client["online"], true);
    }
    #[test]
    fn machine_removal_refuses_online_clients_and_reports_missing_ids() {
        let (wire, _) = Wire::channel(1);
        let state = Arc::new(Relay {
            inner: Mutex::new(Inner::default()),
            limits: RelayLimits::default(),
            state_path: std::env::temp_dir().join(format!("relay-{}.json", crate::random_id())),
            admin_root: PathBuf::new(),
            admin_hash: Mutex::new(None),
            admin_sessions: Mutex::new(HashMap::new()),
            admin_attempts: crate::auth::AttemptLimiter::default(),
            admin_crypto: Arc::new(Semaphore::new(1)),
            token: None,
            access_token: None,
            register_order: Mutex::new(Vec::new()),
            started: Instant::now(),
            listen_port: std::sync::OnceLock::new(),
            https: false,
            public_ip: Mutex::new(None),
        });
        {
            let mut inner = state.inner.lock().unwrap();
            inner
                .records
                .insert("offline1".into(), json!({"id":"offline1"}));
            inner
                .records
                .insert("online01".into(), json!({"id":"online01"}));
            inner.live.insert(
                "online01".into(),
                Live {
                    generation: "g".into(),
                    tx: wire,
                    last_seen: Instant::now(),
                    streaming: false,
                    binary_ws: false,
                    ws_flow_control: false,
                    ws_input_flow_control: false,
                    peer_ip: None,
                    connect_ms: None,
                    rtt_ms: None,
                },
            );
        }
        assert!(!remove_client(&state, "online01"), "online client is kept");
        assert!(state.inner.lock().unwrap().records.contains_key("online01"));
        assert!(
            remove_client(&state, "offline1"),
            "offline client is removed"
        );
        assert!(!state.inner.lock().unwrap().records.contains_key("offline1"));
        assert!(
            !remove_client(&state, "missing1"),
            "missing client reports false"
        );
    }
    #[tokio::test]
    async fn raw_binary_tunnels_enforce_owner_and_connection_generation() {
        let (wire, _) = Wire::channel(1);
        let (output, mut input) = mpsc::channel(1);
        let state = Arc::new(Relay {
            inner: Mutex::new(Inner::default()),
            limits: RelayLimits::default(),
            state_path: PathBuf::new(),
            admin_root: PathBuf::new(),
            admin_hash: Mutex::new(None),
            admin_sessions: Mutex::new(HashMap::new()),
            admin_attempts: crate::auth::AttemptLimiter::default(),
            admin_crypto: Arc::new(Semaphore::new(1)),
            token: None,
            access_token: None,
            register_order: Mutex::new(Vec::new()),
            started: Instant::now(),
            listen_port: std::sync::OnceLock::new(),
            https: false,
            public_ip: Mutex::new(None),
        });
        {
            let mut inner = state.inner.lock().unwrap();
            inner.live.insert(
                "owner".into(),
                Live {
                    generation: "current".into(),
                    tx: wire.clone(),
                    last_seen: Instant::now(),
                    streaming: true,
                    binary_ws: true,
                    ws_flow_control: true,
                    ws_input_flow_control: true,
                    peer_ip: None,
                    connect_ms: None,
                    rtt_ms: None,
                },
            );
            inner.tunnels.insert(
                "tunnel".into(),
                Tunnel {
                    owner: "owner".into(),
                    generation: "current".into(),
                    open: None,
                    tx: output,
                    input_ack: None,
                },
            );
        }
        let frame = encode_binary_frame("tunnel", b"desktop frame");
        relay_binary_frame(&state, "other", "current", frame.clone(), &wire);
        relay_binary_frame(&state, "owner", "stale", frame.clone(), &wire);
        assert!(input.try_recv().is_err());
        relay_binary_frame(&state, "owner", "current", frame, &wire);
        assert_eq!(
            input.recv().await,
            Some(Message::Binary(Bytes::from_static(b"desktop frame")))
        );
    }
    #[tokio::test]
    async fn full_body_queue_preserves_terminal_stream_error() {
        let state = Arc::new(Relay {
            inner: Mutex::new(Inner::default()),
            limits: RelayLimits::default(),
            state_path: PathBuf::new(),
            admin_root: PathBuf::new(),
            admin_hash: Mutex::new(None),
            admin_sessions: Mutex::new(HashMap::new()),
            admin_attempts: crate::auth::AttemptLimiter::default(),
            admin_crypto: Arc::new(Semaphore::new(1)),
            token: None,
            access_token: None,
            register_order: Mutex::new(Vec::new()),
            started: Instant::now(),
            listen_port: std::sync::OnceLock::new(),
            https: false,
            public_ip: Mutex::new(None),
        });
        let (wire, _) = Wire::channel(1);
        let guard = PendingGuard {
            state,
            id: "test".to_owned(),
            wire,
            upload: None,
        };
        let (input, output) = mpsc::channel(1);
        input
            .send(Ok(Bytes::from_static(b"partial")))
            .await
            .unwrap();
        let error = Arc::new(Mutex::new(Some("connection lost".to_owned())));
        drop(input);
        let result = axum::body::to_bytes(response_body(output, guard, error), 1024).await;
        assert!(
            result.is_err(),
            "Truncated streams must fail even when terminal error follows a full data queue"
        );
    }
    #[test]
    fn forwarding_rewrites_resources_and_preserves_ws_helper() {
        let html = r#"<!doctype html><html><head><link href="/static/style.css"><script src="//cdn/x.js"></script></head><body><a href="/logout">Out</a><script>const ws=buildWsUrl('/ws/shell');fetch(`/api/files/${id}`);xhr.open('POST', '/api/files/upload');const d='/api/files/download';</script></body></html>"#;
        let html = rewrite_html("abc", html);
        assert!(html.contains("href=\"/winmng/abc/web/static/style.css\""));
        assert!(html.contains("src=\"//cdn/x.js\""));
        assert!(html.contains("buildWsUrl('/ws/shell')"));
        assert!(html.contains("`/winmng/abc/web/api/files/${id}`"));
        assert!(!html.contains("/wsp/winmng/"));
        let navigation = rewrite_html(
            "abc",
            "<script>window.location.href = '/app_modules/' + id;location.href='/app_modules';location.href='/module_store';const vm=new WebSocket('/ws/modules/qemu?id=qemu');</script>",
        );
        assert!(navigation.contains("'/winmng/abc/web/app_modules/' + id"));
        assert!(navigation.contains("location.href='/winmng/abc/web/app_modules'"));
        assert!(navigation.contains("location.href='/winmng/abc/web/module_store'"));
        assert!(navigation.contains("new WebSocket('/ws/modules/qemu?id=qemu')"));
        assert_eq!(html.matches("const base='/winmng/abc/web'").count(), 1);
    }
    #[test]
    fn forwarding_keeps_old_qemu_interfaces_on_the_websocket_tunnel() {
        let html = rewrite_html(
            "abc",
            "<head></head><script>const display=new URL('/api/modules/qemu/ws?id='+encodeURIComponent(id),location.href);fetch('/api/modules/qemu/status?id=qemu');</script>",
        );
        assert!(html.contains("new URL('/ws/modules/qemu?id='+encodeURIComponent(id)"));
        assert!(html.contains("fetch('/winmng/abc/web/api/modules/qemu/status?id=qemu')"));
        assert!(!html.contains("/web/api/modules/qemu/ws"));
    }
    #[test]
    fn forwarding_rewrites_escaped_template_urls_without_unescaping_user_html() {
        let source = r#"<head><script src="&#x2f;static&#x2f;settings.js"></script><link href='&#47;static&#X2F;style.css'><link href="&#x002f;&#47;cdn.example/style.css"><style>.x{background:url('&#x2f;static&#47;image.png')}</style></head><form action="&#47;login"></form><p>&lt;img src=x onerror=alert(1)&gt; &#x2f; &amp;#47;</p>"#;
        let rewritten = rewrite_html("abc", source);
        assert!(rewritten.contains("src=\"/winmng/abc/web/static/settings.js\""));
        assert!(rewritten.contains("href='/winmng/abc/web/static/style.css'"));
        assert!(rewritten.contains("href=\"//cdn.example/style.css\""));
        assert!(rewritten.contains("url('/winmng/abc/web/static/image.png')"));
        assert!(rewritten.contains("action=\"/winmng/abc/web/login\""));
        assert!(rewritten.contains("<p>&lt;img src=x onerror=alert(1)&gt; &#x2f; &amp;#47;</p>"));

        let templates = crate::templates().unwrap();
        let rendered = templates
            .get_template("base.html")
            .unwrap()
            .render(minijinja::context! {})
            .unwrap();
        assert!(rendered.contains("&#x2f;static&#x2f;settings.js"));
        let rewritten = rewrite_html("abc", &rendered);
        assert!(rewritten.contains("src=\"/winmng/abc/web/static/settings.js\""));
        assert!(rewritten.contains("href=\"/winmng/abc/web/static/style.css\""));
    }
    #[test]
    fn cookie_scope_covers_both_web_and_ws() {
        assert_eq!(
            rewrite_cookie("abc", "session=secret; Path=/; HttpOnly; SameSite=Lax").unwrap(),
            "session=secret; HttpOnly; SameSite=Lax; Path=/winmng/abc/"
        );
        assert!(
            !rewrite_cookie("abc", "a=b; Domain=localhost; path=/foo; Secure")
                .unwrap()
                .contains("Domain")
        );
        assert_eq!(rewrite_location("abc", "/login"), "/winmng/abc/web/login");
        assert_eq!(
            rewrite_location("abc", "//example.com/login"),
            "//example.com/login"
        );
        assert_eq!(
            rewrite_location("abc", "/winmng/abc/web/login"),
            "/winmng/abc/web/login"
        );
    }
    #[test]
    fn rejects_ids_that_could_escape_html_or_routes() {
        assert!(valid_client_id("Ab3dE5xZ"));
        assert!(valid_client_id("e9cee752aea14c3dbc990b196d012049"));
        assert!(!valid_client_id("short7"));
        assert!(!valid_client_id("test"));
        assert!(valid_id("test"));
        assert!(!valid_id("../../x"));
        assert!(!valid_id("<script>"));
        assert!(!valid_id(""));
        assert_eq!(
            control_url("https://example.com/"),
            "wss://example.com/winmng/ws"
        );
    }
    #[test]
    fn alternate_scheme_switches_scheme_and_default_port() {
        assert_eq!(
            alternate_scheme("ws://relay.example/winmng/ws"),
            "wss://relay.example/winmng/ws"
        );
        assert_eq!(
            alternate_scheme("ws://relay.example:80/winmng/ws"),
            "wss://relay.example/winmng/ws"
        );
        assert_eq!(
            alternate_scheme("wss://relay.example/winmng/ws"),
            "ws://relay.example/winmng/ws"
        );
        assert_eq!(
            alternate_scheme("wss://[::1]:443/winmng/ws"),
            "ws://[::1]/winmng/ws"
        );
    }
    #[test]
    fn relay_urls_normalize_ip_forms_schemes_and_ipv6() {
        for (input, expected) in [
            ("1.2.3.4", "http://1.2.3.4:8766"),
            (" 1.2.3.4 ", "http://1.2.3.4:8766"),
            ("1.2.3.4:9000", "http://1.2.3.4:9000"),
            ("http://1.2.3.4", "http://1.2.3.4"),
            ("http://1.2.3.4:8766/", "http://1.2.3.4:8766"),
            ("https://relay.example:8443", "https://relay.example:8443"),
            ("https://relay.example", "https://relay.example"),
            ("wss://relay.example:8443", "https://relay.example:8443"),
            ("ws://relay.example:8766", "http://relay.example:8766"),
            ("[::1]", "http://[::1]:8766"),
            ("[::1]:9000", "http://[::1]:9000"),
            ("relay.example", "http://relay.example:8766"),
            // Host case and default ports are canonical so one relay cannot
            // be configured twice.
            ("http://Relay.Example", "http://relay.example"),
            ("http://relay.example:80", "http://relay.example"),
            ("https://relay.example:443", "https://relay.example"),
        ] {
            assert_eq!(normalize_relay(input).as_deref(), Some(expected), "{input}");
        }
        for bad in [
            "",
            "   ",
            "ftp://relay",
            "1.2.3.4:0",
            "1.2.3.4:70000",
            "::1",
            "http://",
            "[::1",
        ] {
            assert_eq!(normalize_relay(bad), None, "{bad}");
        }
        assert_eq!(control_url("1.2.3.4"), "ws://1.2.3.4:8766/winmng/ws");
        // An HTTPS-only proxy (port 443, or a hosted platform) redirects
        // plain HTTP, which aborts the WebSocket handshake: use TLS there.
        assert_eq!(
            control_url("http://ductri.example.hf.space:443/"),
            "wss://ductri.example.hf.space/winmng/ws"
        );
        assert_eq!(
            control_url("https://ductri.example.hf.space"),
            "wss://ductri.example.hf.space/winmng/ws"
        );
        assert_eq!(
            control_url("ws://relay.example:443"),
            "wss://relay.example/winmng/ws"
        );
        // A custom port on an explicit http:// stays plain.
        assert_eq!(
            control_url("http://relay.example:8080"),
            "ws://relay.example:8080/winmng/ws"
        );
    }
    #[test]
    fn relay_targets_merge_legacy_field_deduplicate_and_limit() {
        let targets = relay_targets(
            Some("http://1.2.3.4:8766"),
            &[
                "1.2.3.4".into(),
                "http://1.2.3.4:8766".into(),
                "5.6.7.8:9000".into(),
                "5.6.7.8:9000".into(),
                "  ".into(),
            ],
            true,
        )
        .unwrap();
        assert_eq!(targets, ["http://1.2.3.4:8766", "http://5.6.7.8:9000"]);
        assert_eq!(
            relay_targets(None, &[], true).unwrap(),
            Vec::<String>::new()
        );
        assert!(
            relay_targets(Some("ftp://relay"), &[], true)
                .unwrap_err()
                .contains("Invalid relay URL")
        );
        // Lenient mode (server start) skips a bad entry instead of failing.
        assert_eq!(
            relay_targets(Some("ftp://relay"), &["1.2.3.4".into()], false).unwrap(),
            ["http://1.2.3.4:8766"]
        );
        let many: Vec<String> = (0..=crate::config::MAX_RELAY_SERVERS)
            .map(|index| format!("10.0.0.{index}"))
            .collect();
        assert!(
            relay_targets(None, &many, true)
                .unwrap_err()
                .contains("at most 50")
        );
        assert_eq!(
            relay_targets(None, &many[..crate::config::MAX_RELAY_SERVERS], true)
                .unwrap()
                .len(),
            crate::config::MAX_RELAY_SERVERS
        );
    }
    #[test]
    fn relay_removal_matches_host_or_exact_host_port() {
        let entries = [
            "http://1.2.3.4:8766",
            "https://1.2.3.4:443",
            "http://5.6.7.8:8766",
        ];
        let matched: Vec<_> = entries
            .iter()
            .filter(|entry| relay_matches(entry, "1.2.3.4"))
            .copied()
            .collect();
        assert_eq!(matched, ["http://1.2.3.4:8766", "https://1.2.3.4:443"]);
        let matched: Vec<_> = entries
            .iter()
            .filter(|entry| relay_matches(entry, "1.2.3.4:443"))
            .copied()
            .collect();
        assert_eq!(matched, ["https://1.2.3.4:443"]);
        assert!(relay_matches("http://[::1]:8766", "[::1]"));
        assert!(!relay_matches("http://[::1]:8766", "[::2]"));
        assert!(!relay_matches("http://1.2.3.4:8766", "not a host::bad"));
        assert_eq!(
            relay_host("relay.example"),
            Some(("relay.example".to_owned(), None))
        );
        assert_eq!(
            relay_host("https://relay.example:8443/"),
            Some(("relay.example".to_owned(), Some(8443)))
        );
        assert_eq!(relay_host("ftp://relay"), None);
    }
    #[test]
    fn registration_token_is_constant_time_and_optional_for_legacy_relays() {
        assert!(token_matches(None, "anything"));
        assert!(token_matches(Some("relay-secret"), "relay-secret"));
        assert!(!token_matches(Some("relay-secret"), "relay-secreX"));
        assert!(!token_matches(Some("relay-secret"), ""));
    }
    #[test]
    fn custom_relay_ca_rejects_invalid_and_oversized_files() {
        let path = std::env::temp_dir().join(format!("winmng-relay-ca-{}", crate::random_id()));
        std::fs::write(&path, b"not a certificate").unwrap();
        assert!(relay_ca_connector(&path).is_err());
        std::fs::write(&path, vec![b'x'; 1024 * 1024 + 1]).unwrap();
        assert!(relay_ca_connector(&path).is_err());
        std::fs::remove_file(&path).unwrap();
        assert!(relay_ca_connector(&path).is_err());
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn streamed_request_preserves_duplicate_headers_before_hello_ack() {
        async fn cookies() -> Response {
            let mut response = StatusCode::OK.into_response();
            for cookie in ["session=secret; Path=/", "extra=one; Path=/"] {
                response
                    .headers_mut()
                    .append("set-cookie", HeaderValue::from_str(cookie).unwrap());
            }
            response
        }
        let local = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let local_addr = local.local_addr().unwrap();
        let manager = tokio::spawn(async move {
            axum::serve(local, Router::new().route("/cookies", get(cookies)))
                .await
                .unwrap();
        });
        let (head_tx, head_rx) = oneshot::channel();
        let head_tx = Arc::new(Mutex::new(Some(head_tx)));
        let relay = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let relay_port = relay.local_addr().unwrap().port();
        let app = Router::new().route(
            "/winmng/ws",
            get(move |ws: WebSocketUpgrade| {
                let head_tx = head_tx.clone();
                async move {
                    ws.on_upgrade(move |mut socket| async move {
                        let Some(Ok(Message::Text(hello))) = socket.recv().await else {
                            return;
                        };
                        let hello: Value = serde_json::from_str(&hello).unwrap();
                        assert_eq!(hello["type"], "hello");
                        // Hold hello_ack until after the response. This models
                        // the relay admitting HTTP between registering a live
                        // connection and queuing its capability acknowledgment.
                        for message in [
                            json!({"type":"http_request","req_id":"first","method":"GET","path":"/cookies","headers":[],"stream":true}),
                            json!({"type":"http_request_end","req_id":"first"}),
                        ] {
                            socket
                                .send(Message::Text(message.to_string().into()))
                                .await
                                .unwrap();
                        }
                        while let Some(Ok(Message::Text(message))) = socket.recv().await {
                            let message: Value = serde_json::from_str(&message).unwrap();
                            if matches!(
                                text_field(&message, "type"),
                                "http_response" | "http_response_start"
                            ) {
                                if let Some(head_tx) = head_tx.lock().unwrap().take() {
                                    let _ = head_tx.send(message);
                                }
                                break;
                            }
                        }
                    })
                }
            }),
        );
        let relay_task = tokio::spawn(async move {
            axum::serve(relay, app).await.unwrap();
        });
        let control = format!("ws://127.0.0.1:{relay_port}/winmng/ws");
        let outbound = tokio::spawn(async move {
            client_connection(
                &control,
                "testclient123",
                local_addr,
                reqwest::Client::new(),
            )
            .await
        });
        let head = tokio::time::timeout(Duration::from_secs(3), head_rx)
            .await
            .unwrap()
            .unwrap();
        let cookies = header_pairs(&head["headers"])
            .into_iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
            .map(|(_, value)| value)
            .collect::<Vec<_>>();
        assert_eq!(cookies, ["session=secret; Path=/", "extra=one; Path=/"]);
        assert_eq!(head["type"], "http_response_start");
        outbound.abort();
        relay_task.abort();
        manager.abort();
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn native_peers_stream_http_forward_cookies_and_authenticate_ws() {
        fn assert_manager_headers(headers: &HeaderMap, cookie: &str) {
            assert_eq!(headers[header::COOKIE], cookie);
            assert_eq!(headers[header::AUTHORIZATION], "Bearer manager-access");
            assert_eq!(headers["x-winmng-agent-token"], "manager-agent");
            assert!(
                !headers
                    .keys()
                    .any(|name| relay_credential_header(name.as_str()))
            );
        }
        async fn local_login(headers: HeaderMap) -> Response {
            assert_manager_headers(&headers, "session=manager-session");
            assert!(
                headers
                    .get("origin")
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .starts_with("http://127.0.0.1:")
            );
            let mut response = (StatusCode::SEE_OTHER, "").into_response();
            response
                .headers_mut()
                .insert("location", HeaderValue::from_static("/shell"));
            response.headers_mut().append(
                "set-cookie",
                HeaderValue::from_static("session=secret; Path=/; HttpOnly; SameSite=Lax"),
            );
            response.headers_mut().append(
                "set-cookie",
                HeaderValue::from_static("extra=one; Path=/; HttpOnly"),
            );
            response.headers_mut().append(
                "set-cookie",
                HeaderValue::from_static("svtwinmng_admin=manager-controlled; Path=/; HttpOnly"),
            );
            response
        }
        async fn local_echo(request: Request<Body>) -> Response {
            Response::new(request.into_body())
        }
        async fn local_path(
            OriginalUri(uri): OriginalUri,
            Query(query): Query<HashMap<String, String>>,
        ) -> Response {
            let mut response =
                axum::Json(json!({"uri":uri.to_string(),"path":query["path"],"cmd":query["cmd"]}))
                    .into_response();
            response.headers_mut().insert(
                "content-disposition",
                HeaderValue::from_bytes("attachment; filename=\"báo cáo.txt\"".as_bytes()).unwrap(),
            );
            for (name, value) in [
                (header::CACHE_CONTROL, "private, max-age=37"),
                (header::REFERRER_POLICY, "no-referrer"),
                (header::CONTENT_SECURITY_POLICY, "default-src 'none'"),
            ] {
                response
                    .headers_mut()
                    .insert(name, HeaderValue::from_static(value));
            }
            response
        }
        async fn local_ws(
            OriginalUri(uri): OriginalUri,
            headers: HeaderMap,
            ws: WebSocketUpgrade,
        ) -> Response {
            if headers.get("cookie").and_then(|v| v.to_str().ok()) != Some("session=secret") {
                return StatusCode::UNAUTHORIZED.into_response();
            }
            assert_manager_headers(&headers, "session=secret");
            if uri.path() == "/ws/modules/qemu" {
                assert_eq!(uri.query(), Some("id=qemu%2Etest"));
            }
            ws.on_upgrade(|mut socket| async move {
                while let Some(Ok(message)) = socket.recv().await {
                    if socket.send(message).await.is_err() {
                        break;
                    }
                }
            })
        }
        async fn local_desktop(ws: WebSocketUpgrade) -> Response {
            ws.on_upgrade(|mut socket| async move {
                let config = socket.recv().await.unwrap().unwrap();
                assert!(matches!(config, Message::Text(text) if text == "desktop config"));
                socket
                    .send(Message::Text(
                        json!({"type":"capabilities","frame_ack":true})
                            .to_string()
                            .into(),
                    ))
                    .await
                    .unwrap();
                socket
                    .send(Message::Binary(Bytes::from(vec![37; WS_PAYLOAD_LIMIT])))
                    .await
                    .unwrap();
                let ack = socket.recv().await.unwrap().unwrap();
                assert!(matches!(ack, Message::Text(text) if text == "frame ack"));
                socket
                    .send(Message::Binary(Bytes::from_static(b"next desktop frame")))
                    .await
                    .unwrap();
                while let Some(Ok(message)) = socket.recv().await {
                    if matches!(message, Message::Close(_)) {
                        break;
                    }
                }
            })
        }
        let local = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let local_addr = local.local_addr().unwrap();
        let manager = tokio::spawn(async move {
            axum::serve(
                local,
                Router::new()
                    .route("/login", axum::routing::post(local_login))
                    .route("/api/echo", axum::routing::post(local_echo))
                    .route("/api/path/{*path}", get(local_path))
                    .route("/ws/shell", get(local_ws))
                    .route("/ws/modules/qemu", get(local_ws))
                    .route("/ws/rdp", get(local_desktop))
                    .route("/ws/rdp/input", get(local_ws))
                    .layer(DefaultBodyLimit::disable()),
            )
            .await
            .unwrap();
        });
        let state = Arc::new(Relay {
            inner: Mutex::new(Inner::default()),
            limits: RelayLimits::default(),
            state_path: std::env::temp_dir().join(format!("relay-{}.json", crate::random_id())),
            admin_root: PathBuf::new(),
            admin_hash: Mutex::new(None),
            admin_sessions: Mutex::new(HashMap::new()),
            admin_attempts: crate::auth::AttemptLimiter::default(),
            admin_crypto: Arc::new(Semaphore::new(1)),
            token: None,
            access_token: None,
            register_order: Mutex::new(Vec::new()),
            started: Instant::now(),
            listen_port: std::sync::OnceLock::new(),
            https: false,
            public_ip: Mutex::new(None),
        });
        let relay = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let relay_port = relay.local_addr().unwrap().port();
        let app = state_router(state.clone());
        let relay_task = tokio::spawn(async move {
            axum::serve(
                relay,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let control_url = format!("ws://127.0.0.1:{relay_port}/winmng/ws");
        let outbound_http = client.clone();
        let outbound = tokio::spawn(async move {
            client_connection(&control_url, "testclient123", local_addr, outbound_http).await
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if state
                    .inner
                    .lock()
                    .unwrap()
                    .live
                    .contains_key("testclient123")
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let base = format!("http://127.0.0.1:{relay_port}/winmng/testclient123/web");
        let login = client
            .post(format!("{base}/login"))
            .header("origin", format!("http://127.0.0.1:{relay_port}"))
            .header(
                "cookie",
                "svtwinmng_admin=relay-session; session=manager-session",
            )
            .header("authorization", "Bearer manager-access")
            .header("x-winmng-agent-token", "manager-agent")
            .header("winmng-relay-token", "relay-only")
            .header("x-winmng-relay-admin-token", "relay-admin-only")
            .send()
            .await
            .unwrap();
        assert_eq!(login.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            login.headers()["location"],
            "/winmng/testclient123/web/shell"
        );
        assert_eq!(login.headers().get_all("set-cookie").iter().count(), 2);
        assert!(
            login
                .headers()
                .get_all("set-cookie")
                .iter()
                .all(|value| !value.to_str().unwrap().starts_with("svtwinmng_admin="))
        );
        assert!(
            login
                .headers()
                .get_all("set-cookie")
                .iter()
                .all(|v| v.to_str().unwrap().contains("Path=/winmng/testclient123/"))
        );
        let denied = client
            .post(format!("{base}/login"))
            .header("origin", "https://other.example")
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        let unicode = "Tiếng Việt: nhập lệnh trên Linux 🦀\nđường dẫn /tmp/tệp mới.txt";
        let reply = client
            .post(format!("{base}/api/echo"))
            .body(unicode.to_owned())
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(reply, unicode);
        let path = "/api/path/th%C6%B0%20m%E1%BB%A5c?path=%2Ftmp%2Ft%E1%BB%87p%20m%E1%BB%9Bi.txt&cmd=echo%20Ti%E1%BA%BFng%20Vi%E1%BB%87t";
        let reply = client.get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(
            reply.headers()[header::CACHE_CONTROL],
            "private, max-age=37"
        );
        assert_eq!(reply.headers()[header::REFERRER_POLICY], "no-referrer");
        assert_eq!(
            reply.headers()[header::CONTENT_SECURITY_POLICY],
            "default-src 'none'"
        );
        assert_eq!(reply.headers()[header::CONTENT_TYPE], "application/json");
        assert!(!reply.headers().contains_key(header::X_CONTENT_TYPE_OPTIONS));
        assert_eq!(
            reply.headers()["content-disposition"].as_bytes(),
            "attachment; filename=\"báo cáo.txt\"".as_bytes()
        );
        let payload: Value = reply.json().await.unwrap();
        assert_eq!(payload["uri"], path);
        assert_eq!(payload["path"], "/tmp/tệp mới.txt");
        assert_eq!(payload["cmd"], "echo Tiếng Việt");
        let chunks = 360usize;
        let body = reqwest::Body::wrap_stream(stream::iter(
            (0..chunks).map(|i| Ok::<_, io::Error>(Bytes::from(vec![(i % 251) as u8; CHUNK]))),
        ));
        let mut response = client
            .post(format!("{base}/api/echo"))
            .body(body)
            .send()
            .await
            .unwrap()
            .bytes_stream();
        let mut total = 0usize;
        tokio::time::timeout(Duration::from_secs(20), async {
            while let Some(bytes) = response.next().await {
                let bytes = bytes.unwrap();
                for (index, byte) in bytes.iter().enumerate() {
                    assert_eq!(*byte, (((total + index) / CHUNK) % 251) as u8);
                }
                total += bytes.len();
            }
        })
        .await
        .unwrap();
        assert_eq!(total, chunks * CHUNK);
        assert!(total > V1_LIMIT);
        for endpoint in [
            "shell?sid=test",
            "modules/qemu?id=qemu%2Etest",
            "rdp/input?sid=test",
        ] {
            let mut request =
                format!("ws://127.0.0.1:{relay_port}/winmng/testclient123/wsp/ws/{endpoint}")
                    .into_client_request()
                    .unwrap();
            request.headers_mut().insert(
                "cookie",
                HeaderValue::from_static("svtwinmng_admin=relay-session; session=secret"),
            );
            for (name, value) in [
                ("authorization", "Bearer manager-access"),
                ("x-winmng-agent-token", "manager-agent"),
                ("winmng-relay-token", "relay-only"),
                ("x-winmng-relay-admin-token", "relay-admin-only"),
            ] {
                request
                    .headers_mut()
                    .insert(name, HeaderValue::from_static(value));
            }
            request.headers_mut().insert(
                "origin",
                format!("http://127.0.0.1:{relay_port}").parse().unwrap(),
            );
            let (mut ws, _) = connect_async(request).await.unwrap();
            ws.send(ClientMessage::Binary(Bytes::from_static(&[0, 255, 128, 1])))
                .await
                .unwrap();
            let answer = tokio::time::timeout(Duration::from_secs(3), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(
                answer,
                ClientMessage::Binary(Bytes::from_static(&[0, 255, 128, 1]))
            );
            let unicode = "echo 'Tiếng Việt: ă â đ ê ô ơ ư 🦀'\r\n";
            ws.send(ClientMessage::Text(unicode.into())).await.unwrap();
            let answer = tokio::time::timeout(Duration::from_secs(3), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(answer, ClientMessage::Text(unicode.into()));
            // A binary payload that happens to resemble multiplex framing must
            // remain byte-for-byte intact; only the internal link decodes WMB1.
            let raw = encode_binary_frame("looks_like_a_tunnel", b"arbitrary binary");
            ws.send(ClientMessage::Binary(raw.clone())).await.unwrap();
            let answer = tokio::time::timeout(Duration::from_secs(3), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(answer, ClientMessage::Binary(raw));
            let control = json!({"type":"capabilities","input_ack":true}).to_string();
            ws.send(ClientMessage::Text(control.clone().into()))
                .await
                .unwrap();
            let answer = tokio::time::timeout(Duration::from_secs(3), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(answer, ClientMessage::Text(control.into()));
            let large = Bytes::from(vec![37; 1024 * 1024]);
            ws.send(ClientMessage::Binary(large.clone())).await.unwrap();
            let answer = tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert!(
                matches!(answer, ClientMessage::Binary(bytes) if bytes == large),
                "one desktop-sized message may exceed the burst byte budget"
            );
            // A renderer may acknowledge dozens of chunks in the same turn.
            // Do not overflow the bounded per-tunnel input queue and silently
            // close a healthy session while the local socket is catching up.
            for sequence in 0..256 {
                let payload = format!("burst-{sequence}: Tiếng Việt 🦀");
                let message = if sequence % 2 == 0 {
                    ClientMessage::Text(payload.into())
                } else {
                    ClientMessage::Binary(Bytes::from(payload))
                };
                ws.send(message).await.unwrap();
            }
            for sequence in 0..256 {
                let payload = format!("burst-{sequence}: Tiếng Việt 🦀");
                let expected = if sequence % 2 == 0 {
                    ClientMessage::Text(payload.into())
                } else {
                    ClientMessage::Binary(Bytes::from(payload))
                };
                let answer = tokio::time::timeout(Duration::from_secs(5), ws.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                assert_eq!(answer, expected, "input burst remains ordered and lossless");
            }
            let _ = ws.close(None).await;
        }
        // Exercise the actual control socket, not just the WMB1 decoder: text
        // handshake, maximum legal desktop packet, then reverse frame credit.
        let (mut desktop, _) = connect_async_with_config(
            format!("ws://127.0.0.1:{relay_port}/winmng/testclient123/wsp/ws/rdp"),
            Some(websocket_config()),
            true,
        )
        .await
        .unwrap();
        desktop
            .send(ClientMessage::Text("desktop config".into()))
            .await
            .unwrap();
        let capabilities = tokio::time::timeout(Duration::from_secs(5), desktop.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(capabilities, ClientMessage::Text(text) if text.contains("capabilities")));
        let frame = tokio::time::timeout(Duration::from_secs(5), desktop.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(
            matches!(frame, ClientMessage::Binary(bytes) if bytes.len() == WS_PAYLOAD_LIMIT && bytes.iter().all(|&byte| byte == 37))
        );
        desktop
            .send(ClientMessage::Text("frame ack".into()))
            .await
            .unwrap();
        let next = tokio::time::timeout(Duration::from_secs(5), desktop.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(next, ClientMessage::Binary(bytes) if bytes == b"next desktop frame"[..]));
        let _ = desktop.close(None).await;
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let clear = {
                    let inner = state.inner.lock().unwrap();
                    inner.pending.is_empty() && inner.tunnels.is_empty()
                };
                if clear {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        outbound.abort();
        let _ = outbound.await;
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if !state
                    .inner
                    .lock()
                    .unwrap()
                    .live
                    .contains_key("testclient123")
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("Cancelling an outbound client must close its detached writer/socket");
        relay_task.abort();
        manager.abort();
    }
}
