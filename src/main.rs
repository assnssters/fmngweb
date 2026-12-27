mod assets;
mod auth;
mod builtins;
mod common;
mod config;
mod logging;
mod relay;
mod transport;
mod windows_agent;
mod windows_installer;
mod windows_service;
include!(concat!(env!("OUT_DIR"), "/feature_modules.rs"));
#[cfg(winmng_feature = "dashboard")]
use dashboard as system;
#[cfg(winmng_feature = "monitor")]
use monitor as remote;

use axum::{
    Router,
    body::Body,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode, header},
    middleware,
    response::{Html, IntoResponse, Response},
    routing::get,
};
use minijinja::{Environment, context, value::Kwargs};
use serde_json::json;
use std::{io::IsTerminal, path::PathBuf, sync::Arc};

#[derive(Clone)]
pub struct AppState {
    pub root: PathBuf,
    /// True when the public listener serves HTTPS, so cookies get `Secure`.
    pub secure_cookies: bool,
    pub auth: Arc<auth::AuthState>,
    #[cfg(winmng_feature = "files")]
    pub files: Arc<files::FilesState>,
    #[cfg(winmng_feature = "modules")]
    pub modules: Arc<modules::ModulesState>,
    #[cfg(winmng_feature = "dashboard")]
    pub system: Arc<system::SystemState>,
    #[cfg(winmng_feature = "shell")]
    pub shell: Arc<shell::ShellState>,
    #[cfg(winmng_feature = "monitor")]
    pub remote: Arc<remote::RemoteState>,
    templates: Arc<Environment<'static>>,
}

#[derive(Debug)]
pub struct ApiError(pub StatusCode, pub String);
impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.1)
    }
}
impl std::error::Error for ApiError {}
impl From<std::io::Error> for ApiError {
    fn from(e: std::io::Error) -> Self {
        let status = match e.kind() {
            std::io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
            std::io::ErrorKind::PermissionDenied => StatusCode::FORBIDDEN,
            std::io::ErrorKind::AlreadyExists => StatusCode::CONFLICT,
            std::io::ErrorKind::InvalidInput => StatusCode::BAD_REQUEST,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self(status, e.to_string())
    }
}
impl From<serde_json::Error> for ApiError {
    fn from(e: serde_json::Error) -> Self {
        Self(StatusCode::BAD_REQUEST, e.to_string())
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if self.0.is_server_error() {
            logging::error(format!("HTTP {}: {}", self.0, self.1));
        }
        (self.0, axum::Json(json!({"error":self.1}))).into_response()
    }
}

pub fn random_id() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("operating system random number generator unavailable");
    hex(&bytes)
}

/// Generate a compact, route-safe persistent relay client ID (48 random bits).
pub fn client_id() -> String {
    const ALPHABET: &[u8; 64] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-";
    let mut bytes = [0u8; 6];
    getrandom::fill(&mut bytes).expect("operating system random number generator unavailable");
    let mut id = String::with_capacity(8);
    for index in 0..8 {
        let bit = index * 6;
        let mut value = 0u8;
        for offset in 0..6 {
            let source_bit = bit + offset;
            let set = (bytes[source_bit / 8] >> (7 - source_bit % 8)) & 1;
            value = (value << 1) | set;
        }
        id.push(ALPHABET[value as usize] as char);
    }
    id
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 15) as usize] as char);
    }
    out
}
pub fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn templates() -> Result<Environment<'static>, Box<dyn std::error::Error>> {
    let mut env = Environment::new();
    env.add_function(
        "url_for",
        |endpoint: String, kwargs: Kwargs| -> Result<String, minijinja::Error> {
            if endpoint == "static" {
                let file: String = kwargs.get("filename")?;
                kwargs.assert_all_used()?;
                Ok(format!("/static/{file}"))
            } else {
                Ok(format!("/{endpoint}"))
            }
        },
    );
    env.add_function("get_flashed_messages", |state: &minijinja::State| {
        state.lookup("messages").unwrap_or_default()
    });
    env.add_function("builtin_sections", || {
        minijinja::Value::from_serialize(builtins::sections())
    });
    env.add_function("builtin_home", builtins::home);
    env.add_function("builtin_enabled", |name: String| builtins::enabled(&name));
    for (name, source) in assets::TEMPLATES.iter().chain(builtins::TEMPLATES) {
        env.add_template(name, source)?;
    }
    Ok(env)
}

pub fn render(
    state: &AppState,
    name: &str,
    data: minijinja::Value,
) -> Result<Html<String>, ApiError> {
    state
        .templates
        .get_template(name)
        .and_then(|t| t.render(data))
        .map(Html)
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, format!("Template: {e}")))
}

fn error_response(state: &AppState, status: StatusCode, message: &str) -> Response {
    let title = match status {
        StatusCode::OK => "Your workspace is ready",
        StatusCode::NOT_FOUND => "We couldn't find that page",
        StatusCode::FORBIDDEN => "Access isn't available",
        StatusCode::UNAUTHORIZED => "Sign in to continue",
        StatusCode::TOO_MANY_REQUESTS => "Let's pause for a moment",
        StatusCode::BAD_REQUEST => "Something doesn't look right",
        StatusCode::METHOD_NOT_ALLOWED => "That action isn't available",
        StatusCode::PAYLOAD_TOO_LARGE => "That request is too large",
        _ if status.is_server_error() => "Something went wrong",
        _ => "We couldn't complete that request",
    };
    match render(
        state,
        "error.html",
        context! {
            status => status.as_u16(), title => title, message => message,
            home_url => builtins::home(), action_label => "Go home",
        },
    ) {
        Ok(html) => (status, html).into_response(),
        Err(_) => (status, "Unable to display this page. Please try again.").into_response(),
    }
}

fn wants_html(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|value| value.contains("text/html"))
}

async fn html_errors(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: middleware::Next,
) -> Response {
    let page = !request.uri().path().starts_with("/api/")
        && !request.uri().path().starts_with("/ws/")
        && !request.uri().path().starts_with("/static/");
    let browser = wants_html(request.headers());
    let mut response = next.run(request).await;
    let status = response.status();
    let html = response
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|value| value.as_bytes().starts_with(b"text/html"));
    if page && browser && (status.is_client_error() || status.is_server_error()) && !html {
        // API contracts stay JSON. HTML navigation receives an escaped error
        // page and a generic message rather than internal filesystem details.
        let message = if status.is_server_error() {
            "The server couldn't finish this request. Try again in a moment."
        } else if status == StatusCode::TOO_MANY_REQUESTS {
            "There have been too many requests. Please wait before trying again."
        } else {
            "Check your request and try again, or return to the home page."
        };
        let mut page = error_response(&state, status, message);
        // Preserve method/throttling contracts when rendering an HTML error.
        for name in [header::ALLOW, header::RETRY_AFTER] {
            for value in response.headers().get_all(&name) {
                page.headers_mut().append(name.clone(), value.clone());
            }
        }
        response = page;
    }
    let headers = response.headers_mut();
    // Keep content-based revalidation for embedded assets. Page and API
    // responses have no explicit cache policy and must not retain user data.
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert_with(|| "no-store".parse().unwrap());
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    headers.insert("referrer-policy", "same-origin".parse().unwrap());
    response
}

async fn not_found(State(state): State<AppState>, request: axum::extract::Request) -> Response {
    let path = request.uri().path();
    if path == "/" {
        let home = builtins::home();
        if home != "/" {
            return axum::response::Redirect::to(home).into_response();
        }
        if builtins::SECTIONS.is_empty() {
            return error_response(
                &state,
                StatusCode::OK,
                "No sections are included in this build.",
            );
        }
    }
    if path.starts_with("/api/") || path.starts_with("/ws/") || path.starts_with("/static/") {
        return ApiError(StatusCode::NOT_FOUND, "Route not found".into()).into_response();
    }
    error_response(
        &state,
        StatusCode::NOT_FOUND,
        "The page may have moved, or this section isn't included. Use the menu to find an available page.",
    )
}
async fn static_file(
    State(_s): State<AppState>,
    Path(path): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    use sha2::{Digest, Sha256};
    let path = path.trim_start_matches('/');
    let Some((mime, body)) = assets::static_asset(path) else {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "Static asset not found".into(),
        ));
    };
    // Revalidate by content so navigating between pages reuses the embedded
    // libraries, and a rebuilt executable never leaves an old client cached.
    let etag = format!("\"{:x}\"", Sha256::digest(body));
    let cached = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value.split(',').any(|tag| {
                let tag = tag.trim();
                tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag
            })
        });
    let response = Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header(header::ETAG, etag)
        .header(header::CACHE_CONTROL, "private, max-age=0, must-revalidate");
    if cached {
        Ok(response
            .status(StatusCode::NOT_MODIFIED)
            .body(Body::empty())
            .unwrap())
    } else {
        Ok(response
            .header(header::CONTENT_LENGTH, body.len())
            .body(Body::from(body))
            .unwrap())
    }
}

fn router(s: AppState) -> Router {
    Router::new()
        .route(
            "/login",
            get(auth::login_page)
                .post(auth::login)
                .layer(DefaultBodyLimit::max(32 * 1024)),
        )
        .route("/logout", get(auth::logout))
        .route("/health", get(|| async { StatusCode::OK }))
        .route("/static/{*path}", get(static_file))
        .merge(builtins::router())
        .fallback(not_found)
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(s.clone(), auth::guard))
        .layer(middleware::from_fn_with_state(s.clone(), html_errors))
        .with_state(s)
}

#[derive(Default)]
struct Options {
    host: Option<String>,
    port: Option<u16>,
    root: Option<PathBuf>,
    server: Option<String>,
    add_relay: Option<String>,
    list_relay: bool,
    remove_relay: Option<String>,
    relay: bool,
    outbound_only: bool,
    protocol: Option<String>,
    tls_cert: Option<String>,
    tls_key: Option<String>,
    reset_id: bool,
    setpass: Option<String>,
    password_file: Option<PathBuf>,
    admin: bool,
    windows_service: bool,
    install_msi: Option<PathBuf>,
    msi_log: Option<PathBuf>,
    install_msi_worker: Option<PathBuf>,
    agent_session: Option<u32>,
    agent_token: Option<String>,
    agent_port: Option<u16>,
    agent_parent_pid: Option<u32>,
    smoke_session_agent: Option<u32>,
    smoke_report: Option<PathBuf>,
    state_file: Option<PathBuf>,
    remote_backend: Option<String>,
    remote_fps: Option<u32>,
    remote_quality: Option<u8>,
    remote_scale: Option<f64>,
    allow_remote_input: bool,
    help: bool,
    version: bool,
    /// Detach and start the server in the background.
    background: bool,
    /// Run the server with this executable's folder first on PATH.
    add_path: bool,
}

/// Set in the detached child so it does not detach a second time.
const BACKGROUND_MARKER: &str = "WINMNG_BACKGROUND_CHILD";

/// True in the detached child started by `detach`.
fn is_background_child() -> bool {
    std::env::var_os(BACKGROUND_MARKER).is_some()
}

/// Set when this process only launched a detached server.
static BACKGROUND_LAUNCHED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn options() -> Result<Options, String> {
    options_from(std::env::args().skip(1))
}

fn options_from(args: impl IntoIterator<Item = String>) -> Result<Options, String> {
    let mut opts = Options::default();
    let mut installer_conflict = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        // Installer actions must stay isolated from all server/action flags,
        // including flags added to this parser in the future.
        if !matches!(
            arg.as_str(),
            "--help"
                | "-h"
                | "--version"
                | "-V"
                | "--root"
                | "--install-msi"
                | "--msi-log"
                | "--install-msi-worker"
        ) && installer_conflict.is_none()
        {
            installer_conflict = Some(arg.clone());
        }
        match arg.as_str() {
            "--help" | "-h" => opts.help = true,
            "--version" | "-V" => opts.version = true,
            "--add-path" => opts.add_path = true,
            "--background" | "-b" => opts.background = true,
            "--relay" => opts.relay = true,
            "--outbound-only" => opts.outbound_only = true,
            "--protocol" => {
                opts.protocol = Some(args.next().ok_or("--protocol requires http or https")?)
            }
            "--tls-cert" => {
                opts.tls_cert = Some(
                    args.next()
                        .ok_or("--tls-cert requires a PEM certificate path")?,
                )
            }
            "--tls-key" => {
                opts.tls_key = Some(
                    args.next()
                        .ok_or("--tls-key requires a PEM private key path")?,
                )
            }
            "--reset-id" => opts.reset_id = true,
            "--admin" => opts.admin = true,
            "--windows-service" => opts.windows_service = true,
            "--install-msi" => {
                opts.install_msi = Some(
                    args.next()
                        .ok_or("--install-msi requires an MSI file")?
                        .into(),
                )
            }
            "--msi-log" => {
                opts.msi_log = Some(args.next().ok_or("--msi-log requires a log file")?.into())
            }
            "--install-msi-worker" => {
                opts.install_msi_worker = Some(
                    args.next()
                        .ok_or("--install-msi-worker requires a directory")?
                        .into(),
                )
            }
            "--host" => opts.host = Some(args.next().ok_or("--host requires an address")?),
            "--port" => {
                opts.port = Some(
                    args.next()
                        .ok_or("--port requires a number")?
                        .parse()
                        .map_err(|_| "Invalid port")?,
                )
            }
            "--root" => opts.root = Some(args.next().ok_or("--root requires a directory")?.into()),
            "--server" => opts.server = Some(args.next().ok_or("--server requires a URL")?),
            "--add-relay" => {
                opts.add_relay = Some(args.next().ok_or("--add-relay requires an IP or URL")?)
            }
            "--list-relay" => opts.list_relay = true,
            "--remove-relay" => {
                opts.remove_relay = Some(args.next().ok_or("--remove-relay requires an IP")?)
            }
            "--setpass" => opts.setpass = Some(args.next().ok_or("--setpass requires a password")?),
            "--reg-pass-once-file" => {
                opts.password_file = Some(args.next().ok_or("Password file required")?.into())
            }
            "--state-file" => {
                opts.state_file = Some(args.next().ok_or("State file required")?.into())
            }
            "--remote-backend" => {
                opts.remote_backend = Some(
                    args.next()
                        .ok_or("--remote-backend requires auto, x11, wayland, gpu, or windows")?,
                )
            }
            "--remote-fps" => {
                opts.remote_fps = Some(
                    args.next()
                        .ok_or("--remote-fps requires a number")?
                        .parse()
                        .map_err(|_| "Invalid remote FPS")?,
                )
            }
            "--remote-quality" => {
                opts.remote_quality = Some(
                    args.next()
                        .ok_or("--remote-quality requires a number")?
                        .parse()
                        .map_err(|_| "Invalid remote JPEG quality")?,
                )
            }
            "--remote-scale" => {
                opts.remote_scale = Some(
                    args.next()
                        .ok_or("--remote-scale requires a number")?
                        .parse()
                        .map_err(|_| "Invalid remote scale")?,
                )
            }
            "--allow-remote-input" => opts.allow_remote_input = true,
            "--agent-session" => {
                opts.agent_session = Some(
                    args.next()
                        .ok_or("Session ID required")?
                        .parse()
                        .map_err(|_| "Invalid session ID")?,
                )
            }
            "--agent-token" => opts.agent_token = Some(args.next().ok_or("Agent token required")?),
            "--agent-port" => {
                opts.agent_port = Some(
                    args.next()
                        .ok_or("Agent port required")?
                        .parse()
                        .map_err(|_| "Invalid agent port")?,
                )
            }
            "--agent-parent-pid" => {
                opts.agent_parent_pid = Some(
                    args.next()
                        .ok_or("Agent parent PID required")?
                        .parse()
                        .map_err(|_| "Invalid agent parent PID")?,
                )
            }
            "--smoke-session-agent" => {
                opts.smoke_session_agent = Some(
                    args.next()
                        .ok_or("--smoke-session-agent requires a session ID")?
                        .parse()
                        .map_err(|_| "Invalid smoke session ID")?,
                )
            }
            "--smoke-report" => {
                opts.smoke_report =
                    Some(args.next().ok_or("--smoke-report requires a path")?.into())
            }
            _ => return Err(format!("Unknown option: {arg}. Use --help.")),
        }
    }
    if opts.install_msi_worker.is_some()
        && (opts.install_msi.is_some()
            || opts.root.is_some()
            || opts.msi_log.is_some()
            || installer_conflict.is_some())
    {
        return Err("--install-msi-worker must stand alone (except --help or --version)".into());
    }
    if opts.msi_log.is_some() && opts.install_msi.is_none() {
        return Err("--msi-log requires --install-msi".into());
    }
    if opts.install_msi.is_some()
        && let Some(conflict) = installer_conflict
    {
        return Err(format!("--install-msi cannot be combined with {conflict}"));
    }
    // Help/version are information-only, even for Windows-only actions.
    if !opts.help && !opts.version && !cfg!(windows) {
        if opts.install_msi.is_some() {
            return Err("--install-msi requires Windows".into());
        }
        if opts.install_msi_worker.is_some() {
            return Err("--install-msi-worker requires Windows".into());
        }
    }
    if opts.windows_service && !opts.help && !opts.version {
        if !cfg!(windows) {
            return Err("--windows-service requires Windows".into());
        }
        if opts.admin
            || opts.relay
            || opts.reset_id
            || opts.setpass.is_some()
            || opts.password_file.is_some()
            || opts.add_relay.is_some()
            || opts.list_relay
            || opts.remove_relay.is_some()
            || opts.agent_session.is_some()
            || opts.agent_token.is_some()
            || opts.agent_port.is_some()
            || opts.agent_parent_pid.is_some()
        {
            return Err("--windows-service cannot be combined with admin, relay, credentials, ID reset or session-agent commands".into());
        }
        if !opts.root.as_ref().is_some_and(|root| root.is_absolute()) {
            return Err("--windows-service requires --root with an absolute data directory".into());
        }
    }
    Ok(opts)
}

fn home_dir() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let home = if cfg!(windows) {
        std::env::var_os("USERPROFILE")
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let mut drive = std::env::var_os("HOMEDRIVE")?;
                drive.push(std::env::var_os("HOMEPATH")?);
                Some(drive)
            })
    } else {
        std::env::var_os("HOME").filter(|s| !s.is_empty())
    }
    .ok_or("cannot determine the user home directory")?;
    Ok(PathBuf::from(home))
}

#[cfg(winmng_feature = "shell")]
fn terminal_home(value: Option<&str>) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let home = home_dir()?;
    let path = match value.filter(|value| !value.trim().is_empty()) {
        None | Some("~") | Some("~/") | Some("~\\") => home,
        Some(value) if value.starts_with("~/") || value.starts_with("~\\") => {
            home.join(&value[2..])
        }
        Some(value) => PathBuf::from(value),
    };
    let path = std::fs::canonicalize(&path).map_err(|error| {
        std::io::Error::new(
            error.kind(),
            format!("Terminal home {}: {error}", path.display()),
        )
    })?;
    if !path.is_dir() {
        return Err(format!("Terminal home is not a directory: {}", path.display()).into());
    }
    Ok(path)
}

fn data_root(explicit: Option<PathBuf>) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if let Some(path) = explicit {
        std::fs::create_dir_all(&path)?;
        return Ok(std::fs::canonicalize(path)?);
    }
    let root = home_dir()?.join(".winmng");
    std::fs::create_dir_all(&root)?;
    Ok(std::fs::canonicalize(root)?)
}

/// Start this executable again as a detached server process and return.
///
/// The child repeats the same command line with a marker environment variable,
/// so it runs the server instead of detaching a second time. Its output goes to
/// the data directory log because the launching terminal may close at once.
fn detach(root: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let executable = std::env::current_exe()?;
    let mut log_options = std::fs::OpenOptions::new();
    log_options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        log_options.mode(0o600);
    }
    let log = log_options.open(root.join("winmng.log"))?;
    let mut command = std::process::Command::new(executable);
    command
        .args(std::env::args_os().skip(1))
        .env(BACKGROUND_MARKER, "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(log.try_clone()?))
        .stderr(std::process::Stdio::from(log));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // setsid detaches from the controlling terminal, so closing the
        // launching shell neither stops the child nor sends it SIGHUP.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                libc::signal(libc::SIGHUP, libc::SIG_IGN);
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No console is created for the child; it keeps running when the
        // launching terminal closes. CREATE_NO_WINDOW is ignored together
        // with DETACHED_PROCESS.
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    // The launcher must not wait: the child is reparented by the OS when this
    // process exits.
    drop(command.spawn()?);
    Ok(())
}

/// Relay list for the relay CLI commands, where an invalid entry is an error
/// worth reporting instead of being skipped.
/// `PATH` value with `directory` first, unless it is already the first entry.
fn path_with_first(
    directory: &std::path::Path,
    current: &std::ffi::OsStr,
) -> Result<std::ffi::OsString, std::env::JoinPathsError> {
    let mut entries = std::env::split_paths(current).collect::<Vec<_>>();
    if entries.first().map(std::path::PathBuf::as_path) == Some(directory) {
        return Ok(std::ffi::OsString::from(current));
    }
    entries.retain(|entry| entry != directory);
    entries.insert(0, directory.to_path_buf());
    std::env::join_paths(entries)
}

fn relay_targets(config: &config::Config) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    relay::relay_targets(config.server.as_deref(), &config.relay.servers, true)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error).into())
}

/// Port a relay URL actually connects to: the explicit one, else the
/// scheme default (80/443), else the WinMNG relay port.
fn relay_port(url: &str) -> Option<u16> {
    let (_, port) = relay::relay_host(url)?;
    let scheme = url
        .split_once("://")
        .map(|(scheme, _)| scheme.to_ascii_lowercase());
    Some(port.unwrap_or(match scheme.as_deref() {
        Some("https" | "wss") => 443,
        Some("http" | "ws") => 80,
        _ => relay::DEFAULT_RELAY_PORT,
    }))
}

/// Short TCP connectivity check against a relay's control endpoint.
async fn check_relay(url: &str) -> Result<u128, String> {
    let (host, _) = relay::relay_host(url).ok_or("Invalid relay URL")?;
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let port = relay_port(url).ok_or("Invalid relay URL")?;
    let started = std::time::Instant::now();
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        tokio::net::TcpStream::connect((host.as_str(), port)),
    )
    .await
    .map_err(|_| "timeout after 3s".to_owned())?
    .map_err(|error| error.to_string())?;
    Ok(started.elapsed().as_millis())
}

/// Ask a candidate relay whether it is a WinMNG relay.
///
/// `Ok(true)` means the stats API or the relay page identified it,
/// `Ok(false)` means something answered but it is not a relay, and `Err`
/// describes a connection failure.
async fn probe_relay(client: &reqwest::Client, base: &str) -> Result<bool, String> {
    let response = client
        .get(format!("{base}/api/stats"))
        .send()
        .await
        .map_err(|error| error.to_string())?;
    if response.status().is_success()
        && let Ok(text) = response.text().await
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(&text)
        && value.get("total").is_some()
        && value.get("online").is_some()
    {
        return Ok(true);
    }
    let page = client
        .get(format!("{base}/"))
        .send()
        .await
        .map_err(|error| error.to_string())?;
    if !page.status().is_success() {
        return Ok(false);
    }
    let text = page.text().await.map_err(|error| error.to_string())?;
    Ok(text.contains("WinMNG Relay"))
}

fn probe_client() -> Result<reqwest::Client, Box<dyn std::error::Error>> {
    Ok(reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(10))
        .connect_timeout(std::time::Duration::from_secs(10))
        // Some edge/WAF (Render, etc.) blocks reqwest's default User-Agent, so
        // use a browser-like User-Agent so the probe is not rejected before it
        // can read the response.
        .user_agent(
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36",
        )
        // A self-hosted relay commonly uses its own CA; this is a short
        // reachability probe, not a trusted session. On Termux rustls uses
        // webpki-roots (configured via Cargo.toml) instead of the system CA
        // store like curl, so do not force system-native-certs.
        .danger_accept_invalid_certs(true)
        .build()?)
}

async fn add_relay(root: &std::path::Path, target: &str) -> Result<(), Box<dyn std::error::Error>> {
    let config = config::load(root)?;
    let chosen = match relay::relay_host(target) {
        Some((_, Some(_))) => relay::normalize_relay(target)
            .ok_or_else(|| format!("Invalid relay address: {target}"))?,
        Some((host, None)) => {
            // Re-bracket IPv6 so the probe URL stays valid.
            let host = if host.contains(':') {
                format!("[{host}]")
            } else {
                host
            };
            let client = probe_client()?;
            let mut chosen = None;
            // Prioritize the scheme the operator wrote (e.g. `https://…` probes
            // port 443 first) so time is not wasted on closed ports over a weak
            // Termux connection; then try the remaining default ports.
            let mut attempts: Vec<(u16, &'static str)> = Vec::new();
            if target.contains("://")
                && let Some(scheme) = target
                    .split_once("://")
                    .map(|(s, _)| s.to_ascii_lowercase())
            {
                let (port, scheme_name) = match scheme.as_str() {
                    "https" | "wss" => (443, "https"),
                    _ => (80, "http"),
                };
                attempts.push((port, scheme_name));
            }
            for (port, scheme) in [(8766u16, "http"), (80, "http"), (443, "https")] {
                if !attempts.iter().any(|(p, s)| *p == port && *s == scheme) {
                    attempts.push((port, scheme));
                }
            }
            for (port, scheme) in attempts {
                let base = format!("{scheme}://{host}:{port}");
                println!("Probing {base} …");
                match probe_relay(&client, &base).await {
                    Ok(true) => {
                        println!("  {base}: WinMNG relay found");
                        // Store the normalized URL of the endpoint that really
                        // answered, in the same form used everywhere else
                        // (default ports :80/:443 dropped) instead of the probe
                        // URL with an explicit port.
                        let canonical = relay::normalize_relay(&base).unwrap_or(base);
                        chosen = Some(canonical);
                        break;
                    }
                    Ok(false) => println!("  {base}: answered, but not a WinMNG relay"),
                    Err(error) => println!("  {base}: {error}"),
                }
            }
            chosen.ok_or_else(|| {
                format!(
                    "No WinMNG relay answered on {host}. Tried ports 8766 (http), 80 (http) and 443 (https)."
                )
            })?
        }
        None => return Err(format!("Invalid relay address: {target}").into()),
    };
    if relay_targets(&config)?.iter().any(|url| url == &chosen) {
        println!("Relay already configured: {chosen}");
        return Ok(());
    }
    if relay_targets(&config)?.len() >= config::MAX_RELAY_SERVERS {
        return Err(format!(
            "A machine can connect to at most {} relays",
            config::MAX_RELAY_SERVERS
        )
        .into());
    }
    config::update(root, |config| {
        config.relay.servers.push(chosen.clone());
        config::dedup_servers(&mut config.relay.servers);
        Ok(())
    })?;
    println!("Added relay: {chosen}");
    println!("Resolved URL: {chosen}");
    Ok(())
}

async fn list_relays(root: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let config = config::load(root)?;
    let targets = relay_targets(&config)?;
    if targets.is_empty() {
        println!("No relays configured.");
        return Ok(());
    }
    let results = futures_util::future::join_all(targets.iter().map(|url| check_relay(url))).await;
    let mut failed = 0;
    for (index, (url, result)) in targets.iter().zip(results).enumerate() {
        let position = format!("[{}/{}]", index + 1, targets.len());
        match result {
            Ok(ms) => println!("{position} {url}  OK ({ms} ms)"),
            Err(error) => {
                failed += 1;
                println!("{position} {url}  ERROR: {error}");
            }
        }
    }
    println!("Total: {} relay(s)", targets.len());
    if failed > 0 {
        return Err(format!("{failed} of {} relay(s) unreachable", targets.len()).into());
    }
    Ok(())
}

async fn remove_relay(
    root: &std::path::Path,
    target: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut removed = Vec::new();
    let config = config::update(root, |config| {
        let matching: Vec<String> = config
            .relay
            .servers
            .iter()
            .filter(|server| relay::relay_matches(server, target))
            .cloned()
            .collect();
        config
            .relay
            .servers
            .retain(|server| !relay::relay_matches(server, target));
        removed.extend(matching);
        if let Some(server) = config
            .server
            .as_ref()
            .filter(|server| relay::relay_matches(server, target))
            .cloned()
        {
            config.server = None;
            removed.push(server);
        }
        if removed.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("No configured relay matches {target}"),
            ));
        }
        Ok(())
    })?;
    for entry in &removed {
        println!("Removed relay: {entry}");
    }
    let remaining = relay_targets(&config)?;
    if remaining.is_empty() {
        println!("No relays remain configured.");
    } else {
        for (index, url) in remaining.iter().enumerate() {
            println!("[{}/{}] {url}", index + 1, remaining.len());
        }
        println!("Total: {} relay(s)", remaining.len());
    }
    Ok(())
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let opts = options().map_err(std::io::Error::other)?;
    if opts.version {
        println!("winmng {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if opts.help {
        println!(
            "WinMNG 2 — native Rust\n\nwinmng [--host 0.0.0.0] [--port 8765] [--root PATH] [--server URL]
winmng [-b|--background] [--host ADDR] [--port N] [--root PATH] [--server URL]
winmng --install-msi FILE [--root PATH] [--msi-log FILE]
winmng --version\nwinmng --add-path [--outbound-only] --server URL [--root PATH]\nwinmng --add-relay IP[:PORT] | --list-relay | --remove-relay IP [--root PATH]\nwinmng [--protocol http|https] [--tls-cert PEM_PATH] [--tls-key PEM_PATH]\nwinmng [--remote-backend auto|x11|wayland|gpu|windows] [--remote-fps N] [--remote-quality N] [--remote-scale N] [--allow-remote-input]\nwinmng --setpass PASSWORD\nwinmng --reg-pass-once-file PATH\nwinmng --reset-id\nwinmng --relay [--host 0.0.0.0] [--port 8766] [--state-file PATH]\nwinmng --windows-service --root ABSOLUTE_PATH (Windows SCM only)\nwinmng --agent-session ID --agent-token TOKEN --agent-port PORT (internal session agent)\n\n--outbound-only uses a private loopback endpoint without opening a public manager port.
--install-msi is Windows only and requires an already elevated CMD or WinMNG service shell; it never prompts for UAC. Installation is always quiet and detached, with automatic WinMNG restart. Prints status/log paths; --msi-log exports a copy to a new file after completion.
-b, --background starts the server detached from this terminal: the command returns immediately, prints nothing, and logs to <root>/winmng.log.\n--add-relay, --list-relay and --remove-relay manage relay.servers in config.json: a bare IP probes port 8766, then 80, then 443; a machine can connect to at most 50 relays.\n--protocol, --tls-cert and --tls-key override http settings in config.json. TLS paths are relative to the data directory.\n--windows-service runs the installed WinMNG service; use the same explicit --root for password and ID commands.\n--admin requests Windows administrator privileges. An elevated Windows manager automatically tries LocalSystem; ordinary users keep their own account.\nClient HTML/CSS is embedded in this executable. Mutable configuration defaults to ~/.winmng; --root overrides that data directory."
        );
        return Ok(());
    }
    if let Some(session_id) = opts.smoke_session_agent {
        #[cfg(all(windows, winmng_feature = "monitor"))]
        {
            let report = opts
                .smoke_report
                .as_deref()
                .ok_or("--smoke-session-agent requires --smoke-report")?;
            windows_agent::smoke_session_agent(session_id, report)
                .await
                .map_err(std::io::Error::other)?;
            return Ok(());
        }
        #[cfg(not(all(windows, winmng_feature = "monitor")))]
        {
            let _ = session_id;
            return Err("--smoke-session-agent requires the Windows monitor build".into());
        }
    }
    if let Some(id) = opts.agent_session {
        #[cfg(winmng_feature = "monitor")]
        return remote::agent_main(
            id,
            opts.agent_token.ok_or("Agent token required")?,
            opts.agent_port.ok_or("Agent port required")?,
            opts.agent_parent_pid,
        )
        .await;
        #[cfg(not(winmng_feature = "monitor"))]
        {
            let _ = id;
            return Err("Remote desktop is not included in this build".into());
        }
    }
    let root = data_root(opts.root)?;
    std::fs::create_dir_all(&root)?;
    logging::initialize(&root)?;
    if let Some(target) = opts.add_relay {
        return add_relay(&root, &target).await;
    }
    if opts.list_relay {
        return list_relays(&root).await;
    }
    if let Some(target) = opts.remove_relay {
        return remove_relay(&root, &target).await;
    }
    let mut config = config::load(&root)?;
    logging::set_notifications(config.notifications.clone());
    if let Some(value) = opts.protocol {
        config.http.protocol = value;
    }
    if let Some(value) = opts.tls_cert {
        config.http.cert_path = Some(value);
    }
    if let Some(value) = opts.tls_key {
        config.http.key_path = Some(value);
    }
    if let Some(value) = opts.remote_backend {
        config.remote_desktop.backend = value;
    }
    if let Some(value) = opts.remote_fps {
        config.remote_desktop.fps = value;
    }
    if let Some(value) = opts.remote_quality {
        config.remote_desktop.quality = value;
    }
    if let Some(value) = opts.remote_scale {
        config.remote_desktop.scale = value;
    }
    if opts.allow_remote_input {
        config.remote_desktop.allow_input = true;
    }
    // Outbound-only never opens a TLS listener, so https settings without a
    // certificate must not block it.
    if opts.outbound_only && config.http.protocol == "https" && !opts.relay {
        config.http.protocol = "http".into();
    }
    config.validate()?;
    let host = opts
        .host
        .or_else(|| std::env::var("HOST").ok())
        .unwrap_or_else(|| config.host.clone());
    let port = opts
        .port
        .or_else(|| std::env::var("PORT").ok().and_then(|s| s.parse().ok()))
        .unwrap_or(if opts.relay {
            config.relay_port
        } else {
            config.port
        });
    if opts.relay {
        if opts.outbound_only {
            return Err("--outbound-only cannot be combined with --relay".into());
        }
        let path = opts
            .state_file
            .or_else(|| std::env::var_os("SVTWINMNG_STATE").map(PathBuf::from))
            .unwrap_or_else(|| root.join("svtwinmng/svtwinmng_state.json"));
        let relay_token = config
            .relay
            .token
            .clone()
            .or_else(|| std::env::var("WINMNG_RELAY_TOKEN").ok());
        let tls = transport::load_tls(&root, &config.http)?;
        if !root.join("pass.hash").try_exists()?
            && std::io::stdin().is_terminal()
            && std::io::stdout().is_terminal()
        {
            auth::setup_password_interactive(&root)?;
        }
        return relay::serve_with_token_tls_and_root(
            &host,
            port,
            path,
            root.clone(),
            relay_token,
            tls,
        )
        .await;
    }
    if opts.reset_id {
        let id = client_id();
        std::fs::write(root.join("winmng_client_id.txt"), &id)?;
        println!("Forward client ID reset: {id}");
        return Ok(());
    }
    if let Some(password) = opts.setpass {
        auth::save_password(&root, &password)?;
        println!("Password updated.");
        return Ok(());
    }
    if let Some(file) = opts.password_file {
        // Only the first line is the password; a trailing newline is not part
        // of it. The file is left in place for the caller to remove.
        let contents = std::fs::read_to_string(&file)?;
        auth::save_password(&root, contents.lines().next().unwrap_or(""))?;
        println!("Password updated.");
        return Ok(());
    }
    if opts.background && !is_background_child() {
        detach(&root)?;
        BACKGROUND_LAUNCHED.store(true, std::sync::atomic::Ordering::Relaxed);
        return Ok(());
    }
    let server_url = opts
        .server
        .or(config.server.clone())
        .filter(|s| !s.is_empty());
    // A bad entry is skipped with a logged error so it cannot block startup;
    // --server joins the configured relays instead of replacing them.
    let mut relay_servers =
        relay::relay_targets(server_url.as_deref(), &config.relay.servers, false)?;
    if !config.server.as_deref().is_some_and(|s| s.is_empty()) {
        relay_servers = relay::relay_targets(config.server.as_deref(), &relay_servers, false)?;
    }
    relay_servers.dedup();
    if opts.outbound_only && relay_servers.is_empty() {
        return Err(
            "--outbound-only requires --server URL, relay.servers or a server value in config.json"
                .into(),
        );
    }
    let tls = if opts.outbound_only {
        None
    } else {
        transport::load_tls(&root, &config.http)?
    };
    if opts.admin {
        windows_agent::elevate(&root)?;
    }
    if !root.join("pass.hash").try_exists()?
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
    {
        auth::setup_password_interactive(&root)?;
    }
    if !opts.windows_service
        && !windows_installer::is_console_restart()
        && windows_agent::automatic_system(&root).await?
    {
        return Ok(());
    }
    #[cfg(winmng_feature = "modules")]
    std::fs::create_dir_all(root.join("modules"))?;
    #[cfg(winmng_feature = "shell")]
    let terminal_root = terminal_home(config.terminal_home.as_deref())?;
    let s = AppState {
        secure_cookies: tls.is_some(),
        auth: Arc::new(auth::AuthState::new(&root)?),
        #[cfg(winmng_feature = "files")]
        files: Arc::new(files::FilesState::new(&root)),
        #[cfg(winmng_feature = "modules")]
        modules: Arc::new(modules::ModulesState::new(&root)),
        #[cfg(winmng_feature = "dashboard")]
        system: Arc::new(system::SystemState::new(&root)),
        #[cfg(winmng_feature = "shell")]
        shell: Arc::new(shell::ShellState::new(&terminal_root)),
        #[cfg(winmng_feature = "monitor")]
        remote: Arc::new(remote::RemoteState::new_with_config(
            &root,
            config.remote_desktop.clone(),
        )),
        templates: Arc::new(templates()?),
        root: root.clone(),
    };
    if !s.auth.password_configured() {
        eprintln!(
            "No administrator password: first-run setup is local only. Open /login on this machine or initialize with --reg-pass-once-file. Relay registration waits for setup."
        );
    }
    // Installers may start the server from a terminal script: keep this
    // executable's folder available to shell sessions it launches.
    if opts.add_path
        && let Some(directory) = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
    {
        let current = std::env::var_os("PATH").unwrap_or_default();
        let joined = path_with_first(&directory, &current)?;
        // Single-threaded startup: no other thread reads the environment yet.
        unsafe { std::env::set_var("PATH", joined) };
    }
    let bind_host = if opts.outbound_only {
        "127.0.0.1"
    } else {
        host.as_str()
    };
    let bind_port = if opts.outbound_only { 0 } else { port };
    let listener = tokio::net::TcpListener::bind((bind_host, bind_port))
        .await
        .map_err(|error| {
            std::io::Error::new(
                error.kind(),
                format!("Cannot listen on {bind_host}:{bind_port}: {error}"),
            )
        })?;
    #[cfg(windows)]
    windows_installer::initialize_context(&root, &host, port, opts.windows_service)?;
    #[cfg(winmng_feature = "monitor")]
    remote::start_agents(&s.remote);
    let app = router(s.clone());
    // Relay traffic reaches a private HTTP bridge when the public listener is
    // TLS, avoiding certificate trust exceptions and public inbound access.
    let mut bridge = None;
    if !relay_servers.is_empty() {
        let local_addr = if tls.is_some() {
            let local = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
            let address = local.local_addr()?;
            let local_app = app.clone();
            bridge = Some(tokio::spawn(transport::serve(
                local,
                local_app,
                None,
                std::future::pending(),
            )));
            address
        } else {
            listener.local_addr()?
        };
        let relay_token = config
            .relay
            .token
            .clone()
            .or_else(|| std::env::var("WINMNG_RELAY_TOKEN").ok());
        let auth = s.auth.clone();
        tokio::spawn(async move {
            // Never expose a first-run loopback setup form through a relay.
            auth.wait_until_password_configured().await;
            relay::start_clients(relay_servers, local_addr, root, relay_token);
        });
    }
    if opts.outbound_only {
        println!(
            "WinMNG outbound-only: private relay endpoint http://{} (Rust)",
            listener.local_addr()?
        );
    } else {
        println!(
            "WinMNG listening on {}://{} (Rust)",
            if tls.is_some() { "https" } else { "http" },
            listener.local_addr()?
        );
    }
    windows_agent::notify_ready()?;
    windows_service::notify_ready()?;
    #[cfg(winmng_feature = "shell")]
    let shell = s.shell.clone();
    #[cfg(winmng_feature = "modules")]
    let modules = s.modules.clone();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let server = transport::serve(listener, app, tls, async move {
        shutdown_signal().await;
        #[cfg(winmng_feature = "shell")]
        shell.shutdown();
        #[cfg(winmng_feature = "monitor")]
        remote::stop_agents();
        #[cfg(winmng_feature = "modules")]
        modules.shutdown().await;
        let _ = shutdown_tx.send(());
    });
    let mut server = std::pin::pin!(std::future::IntoFuture::into_future(server));
    let result = tokio::select! {
        result = &mut server => result,
        _ = shutdown_rx => {
            tokio::time::timeout(std::time::Duration::from_secs(5), &mut server)
                .await.unwrap_or(Ok(()))
        }
    };
    #[cfg(winmng_feature = "monitor")]
    remote::stop_agents();
    if let Some(bridge) = bridge {
        bridge.abort();
        let _ = bridge.await;
    }
    result?;
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(windows)]
    if windows_service::is_service() {
        windows_service::shutdown_requested().await;
        return;
    }
    #[cfg(unix)]
    {
        if let Ok(mut terminate) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = terminate.recv() => {} }
            return;
        }
    }
    #[cfg(windows)]
    {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = async {
                while !windows_installer::stop_requested() {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                }
            } => {},
        }
    }
    #[cfg(not(windows))]
    let _ = tokio::signal::ctrl_c().await;
}

fn main() {
    let result = start();
    if let Err(e) = result {
        logging::error(e.to_string());
        std::process::exit(1);
    }
    // A background launcher exits at once; the detached child owns the log.
    if !BACKGROUND_LAUNCHED.load(std::sync::atomic::Ordering::Relaxed) {
        logging::clear();
    }
}

fn start() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    windows_installer::prepare_process_environment();
    let opts = match options() {
        Ok(opts) => opts,
        Err(error) => {
            #[cfg(windows)]
            windows_agent::attach_parent_console();
            return Err(std::io::Error::other(error).into());
        }
    };
    if !opts.help && !opts.version {
        if let Some(directory) = opts.install_msi_worker.as_deref() {
            return windows_installer::worker(directory);
        }
        if let Some(msi) = opts.install_msi.as_deref() {
            #[cfg(windows)]
            windows_agent::attach_parent_console();
            return windows_installer::launch(msi, opts.root.as_deref(), opts.msi_log.as_deref());
        }
        if opts.windows_service {
            return windows_service::dispatch();
        }
    }
    #[cfg(windows)]
    windows_agent::attach_parent_console();
    #[cfg(all(winmng_feature = "monitor", target_os = "linux", target_env = "gnu"))]
    configure_manager_allocator(&opts);
    run_runtime()
}

#[cfg(all(winmng_feature = "monitor", target_os = "linux", target_env = "gnu"))]
fn configure_manager_allocator(opts: &Options) {
    if opts.relay
        || opts.help
        || opts.version
        || opts.reset_id
        || opts.setpass.is_some()
        || opts.password_file.is_some()
        || opts.add_relay.is_some()
        || opts.remove_relay.is_some()
        || opts.list_relay
        || glibc_malloc_configured(std::env::vars_os())
    {
        return;
    }
    // Keep glibc's initial 128 KiB mmap threshold. Adaptive growth can strand
    // raw frames and smaller I420 planes in separate arenas on every reconnect.
    // SAFETY: process-wide, once before Tokio starts any worker threads.
    unsafe { libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024) };
}

#[cfg(all(winmng_feature = "monitor", target_os = "linux", target_env = "gnu"))]
fn glibc_malloc_configured(
    mut vars: impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> bool {
    vars.any(|(key, value)| {
        key.as_encoded_bytes().starts_with(b"MALLOC_")
            || key == "GLIBC_TUNABLES"
                && value
                    .as_encoded_bytes()
                    .split(|&c| c == b':')
                    .any(|s| s.starts_with(b"glibc.malloc."))
    })
}

fn run_runtime() -> Result<(), Box<dyn std::error::Error>> {
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .clamp(2, 4);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .max_blocking_threads(32)
        .enable_all()
        .build()?;
    let result = runtime.block_on(run());
    // Blocking filesystem operations cannot be cancelled. Do not let an open
    // archive, device, or stalled filesystem keep shutdown waiting forever.
    runtime.shutdown_timeout(std::time::Duration::from_secs(2));
    result
}

#[cfg(test)]
mod cli_tests {
    #[cfg(all(winmng_feature = "monitor", target_os = "linux", target_env = "gnu"))]
    #[test]
    fn manager_preserves_explicit_glibc_allocator_tuning() {
        let configured = |key: &str, value: &str| {
            super::glibc_malloc_configured(std::iter::once((key.into(), value.into())))
        };
        assert!(configured("MALLOC_MMAP_THRESHOLD_", "131072"));
        assert!(configured("MALLOC_ARENA_MAX", "2"));
        assert!(configured(
            "GLIBC_TUNABLES",
            "glibc.cpu.hwcaps=-AVX:glibc.malloc.mmap_threshold=65536"
        ));
        assert!(!configured("GLIBC_TUNABLES", "glibc.cpu.hwcaps=-AVX"));
        assert!(!configured("HOME", "/tmp"));
    }

    use super::*;

    fn parse(args: &[&str]) -> Result<Options, String> {
        options_from(args.iter().map(|arg| (*arg).to_owned()))
    }

    #[test]
    fn version_and_add_path_flags_parse() {
        assert!(parse(&["--version"]).unwrap().version);
        assert!(parse(&["-V"]).unwrap().version);
        assert!(parse(&["--add-path"]).unwrap().add_path);
        assert!(!parse(&[]).unwrap().version);
    }

    #[test]
    fn background_flag_parses_short_and_long() {
        assert!(parse(&["-b"]).unwrap().background);
        assert!(parse(&["--background"]).unwrap().background);
        assert!(
            parse(&["-b", "--root", "/tmp/x", "--port", "8791"])
                .unwrap()
                .background
        );
        assert!(!parse(&[]).unwrap().background);
    }

    #[test]
    fn installer_help_and_version_parse_paths_without_platform_checks() {
        for information in ["--help", "-h", "--version", "-V"] {
            let opts = parse(&[
                "--install-msi",
                r"C:\Tiếng Việt\update & tools.msi",
                "--root",
                r"D:\WinMNG data",
                "--msi-log",
                r"D:\Logs\install ' & !.log",
                information,
            ])
            .unwrap();
            assert!(opts.help || opts.version);
            assert_eq!(
                opts.install_msi.as_deref(),
                Some(std::path::Path::new(r"C:\Tiếng Việt\update & tools.msi"))
            );
            assert_eq!(
                opts.root.as_deref(),
                Some(std::path::Path::new(r"D:\WinMNG data"))
            );
            assert_eq!(
                opts.msi_log.as_deref(),
                Some(std::path::Path::new(r"D:\Logs\install ' & !.log"))
            );
            let worker = parse(&["--install-msi-worker", "private-job", information]).unwrap();
            assert!(worker.help || worker.version);
            assert_eq!(
                worker.install_msi_worker.as_deref(),
                Some(std::path::Path::new("private-job"))
            );
        }
    }

    #[test]
    fn installer_flags_require_values_and_log_requires_launch() {
        for flag in ["--install-msi", "--msi-log", "--install-msi-worker"] {
            let error = parse(&[flag]).err().unwrap();
            assert!(error.starts_with(flag) && error.contains("requires"));
        }
        for args in [
            vec!["--msi-log", "unused.log"],
            vec!["--msi-log", "unused.log", "--root", "unused", "--help"],
        ] {
            assert_eq!(
                parse(&args).err().unwrap(),
                "--msi-log requires --install-msi"
            );
        }
    }

    #[test]
    fn installer_actions_reject_other_commands_and_server_settings() {
        for extra in [
            vec!["--host", "127.0.0.1"],
            vec!["--port", "8765"],
            vec!["--server", "https://relay.invalid"],
            vec!["--add-relay", "127.0.0.1"],
            vec!["--list-relay"],
            vec!["--remove-relay", "127.0.0.1"],
            vec!["--relay"],
            vec!["--outbound-only"],
            vec!["--protocol", "http"],
            vec!["--tls-cert", "unused.pem"],
            vec!["--tls-key", "unused.pem"],
            vec!["--reset-id"],
            vec!["--setpass", "unused-password"],
            vec!["--reg-pass-once-file", "unused"],
            vec!["--admin"],
            vec!["--windows-service"],
            vec!["--agent-session", "1"],
            vec!["--agent-token", "unused"],
            vec!["--agent-port", "19001"],
            vec!["--agent-parent-pid", "4242"],
            vec!["--smoke-session-agent", "1"],
            vec!["--smoke-report", "unused"],
            vec!["--state-file", "unused"],
            vec!["--remote-backend", "auto"],
            vec!["--remote-fps", "30"],
            vec!["--remote-quality", "80"],
            vec!["--remote-scale", "1"],
            vec!["--allow-remote-input"],
            vec!["--background"],
            vec!["-b"],
            vec!["--add-path"],
        ] {
            for installer in ["--install-msi", "--install-msi-worker"] {
                let mut args = vec![installer, "unused"];
                args.extend(extra.iter().copied());
                let error = parse(&args).err().unwrap();
                let expected = if installer == "--install-msi" {
                    "--install-msi cannot be combined with"
                } else {
                    "--install-msi-worker must stand alone"
                };
                assert!(error.starts_with(expected), "{args:?}: {error}");
            }
        }
    }

    #[test]
    fn installer_worker_rejects_launch_root_and_log() {
        for extra in [
            vec!["--install-msi", "unused.msi"],
            vec!["--root", "unused"],
            vec!["--msi-log", "unused.log"],
        ] {
            let mut args = vec!["--install-msi-worker", "private-job"];
            args.extend(extra);
            assert!(
                parse(&args)
                    .err()
                    .unwrap()
                    .starts_with("--install-msi-worker must stand alone")
            );
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn installer_actions_reject_non_windows_before_creating_data() {
        for action in ["--install-msi", "--install-msi-worker"] {
            assert_eq!(
                parse(&[action, "unused"]).err().unwrap(),
                format!("{action} requires Windows")
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn installer_actions_parse_on_windows() {
        let launch = parse(&["--install-msi", "unused.msi"]).unwrap();
        assert!(launch.install_msi.is_some());
        assert!(launch.root.is_none() && launch.msi_log.is_none());
        let worker = parse(&["--install-msi-worker", "private-job"]).unwrap();
        assert!(worker.install_msi_worker.is_some());
    }

    #[test]
    fn installer_dispatch_is_early_and_information_only_flags_skip_actions() {
        let source = include_str!("main.rs");
        let start = source
            .split_once("\nfn start()")
            .unwrap()
            .1
            .split_once("\nfn run_runtime()")
            .unwrap()
            .0;
        let dispatch = start
            .split_once("if !opts.help && !opts.version {")
            .unwrap()
            .1;
        let worker = dispatch.find("windows_installer::worker(").unwrap();
        let console = dispatch
            .find("windows_agent::attach_parent_console()")
            .unwrap();
        let launch = dispatch.find("windows_installer::launch(").unwrap();
        let service = dispatch.find("windows_service::dispatch()").unwrap();
        let runtime = dispatch.find("run_runtime()").unwrap();
        assert!(worker < console && console < launch && launch < service && service < runtime);
        assert!(!start.contains("data_root(") && !start.contains("config::load("));

        let run = source
            .split_once("\nasync fn run()")
            .unwrap()
            .1
            .split_once("\nasync fn shutdown_signal()")
            .unwrap()
            .0;
        let version = run.find("if opts.version").unwrap();
        let help = run.find("if opts.help").unwrap();
        let smoke = run
            .find("if let Some(session_id) = opts.smoke_session_agent")
            .unwrap();
        assert!(version < help && help < smoke);
    }

    #[test]
    fn installer_context_initializes_after_bind_before_root_is_moved() {
        let run = include_str!("main.rs")
            .split_once("\nasync fn run()")
            .unwrap()
            .1
            .split_once("\nasync fn shutdown_signal()")
            .unwrap()
            .0
            .split_whitespace()
            .collect::<String>();
        let bind = run
            .find("letlistener=tokio::net::TcpListener::bind")
            .unwrap();
        let context = run
            .find("#[cfg(windows)]windows_installer::initialize_context(&root,&host,port,opts.windows_service)?;")
            .unwrap();
        let relay = run
            .find("relay::start_clients(relay_servers,local_addr,root,relay_token)")
            .unwrap();
        assert!(bind < context && context < relay);
    }

    #[test]
    fn windows_console_shutdown_polls_installer_without_blocking_threads() {
        let shutdown = include_str!("main.rs")
            .split_once("\nasync fn shutdown_signal()")
            .unwrap()
            .1
            .split_once("\nfn main()")
            .unwrap()
            .0
            .split_whitespace()
            .collect::<String>();
        let service = shutdown
            .find("windows_service::shutdown_requested().await")
            .unwrap();
        let poll = shutdown
            .find("while!windows_installer::stop_requested()")
            .unwrap();
        assert!(service < poll);
        assert!(
            shutdown.contains("tokio::time::sleep(std::time::Duration::from_millis(200)).await")
        );
        assert!(shutdown.contains("tokio::select!{_=tokio::signal::ctrl_c()=>{},_=async{"));
        assert!(!shutdown.contains("spawn_blocking") && !shutdown.contains("std::thread"));
    }

    #[test]
    fn add_path_puts_the_directory_first_exactly_once() {
        let directory = std::path::Path::new("/opt/winmng/bin");
        let current = std::ffi::OsStr::new("/usr/bin:/opt/winmng/bin:/bin");
        let joined = path_with_first(directory, current).unwrap();
        let entries: Vec<_> = std::env::split_paths(&joined).collect();
        assert_eq!(
            entries,
            ["/opt/winmng/bin", "/usr/bin", "/bin"].map(std::path::PathBuf::from)
        );
        let already = std::ffi::OsStr::new("/opt/winmng/bin:/usr/bin");
        assert_eq!(
            std::env::split_paths(&path_with_first(directory, already).unwrap())
                .collect::<Vec<_>>(),
            ["/opt/winmng/bin", "/usr/bin"].map(std::path::PathBuf::from)
        );
    }

    #[test]
    fn service_help_is_available_without_starting_scm() {
        let opts = parse(&["--windows-service", "--help"]).unwrap();
        assert!(opts.help && opts.windows_service);
    }

    #[cfg(not(windows))]
    #[test]
    fn service_mode_rejects_non_windows_before_creating_data() {
        let error = parse(&["--windows-service", "--root", "/unused"])
            .err()
            .unwrap();
        assert_eq!(error, "--windows-service requires Windows");
    }

    #[cfg(windows)]
    #[test]
    fn service_requires_explicit_absolute_root() {
        for args in [
            vec!["--windows-service"],
            vec!["--windows-service", "--root", "relative"],
        ] {
            assert!(
                parse(&args)
                    .err()
                    .unwrap()
                    .contains("absolute data directory")
            );
        }
        let opts = parse(&["--windows-service", "--root", r"C:\ProgramData\WinMNG"]).unwrap();
        assert!(opts.windows_service);
    }

    #[test]
    fn parses_session_agent_endpoint() {
        let opts = parse(&[
            "--agent-session",
            "7",
            "--agent-token",
            "abcdef0123456789abcdef0123456789",
            "--agent-port",
            "19001",
            "--agent-parent-pid",
            "4242",
        ])
        .unwrap();
        assert_eq!(opts.agent_session, Some(7));
        assert_eq!(opts.agent_port, Some(19001));
        assert_eq!(opts.agent_parent_pid, Some(4242));
    }

    #[cfg(windows)]
    #[test]
    fn service_rejects_one_shot_commands_and_elevation() {
        for extra in [
            vec!["--admin"],
            vec!["--relay"],
            vec!["--reset-id"],
            vec!["--setpass", "unused-password"],
            vec!["--reg-pass-once-file", "unused"],
            vec!["--add-relay", "127.0.0.1"],
            vec!["--list-relay"],
            vec!["--remove-relay", "127.0.0.1"],
            vec!["--agent-session", "1"],
            vec!["--agent-token", "unused"],
            vec!["--agent-port", "19001"],
            vec!["--agent-parent-pid", "4242"],
        ] {
            let mut args = vec!["--windows-service", "--root", r"C:\ProgramData\WinMNG"];
            args.extend(extra);
            assert!(parse(&args).err().unwrap().contains("cannot be combined"));
        }
    }
}

#[cfg(test)]
mod ui_tests {
    use super::*;

    pub(super) fn state(root: &std::path::Path) -> AppState {
        AppState {
            root: root.to_owned(),
            secure_cookies: false,
            auth: Arc::new(auth::AuthState::new(root).unwrap()),
            #[cfg(winmng_feature = "files")]
            files: Arc::new(files::FilesState::new(root)),
            #[cfg(winmng_feature = "modules")]
            modules: Arc::new(modules::ModulesState::new(root)),
            #[cfg(winmng_feature = "dashboard")]
            system: Arc::new(system::SystemState::new(root)),
            #[cfg(winmng_feature = "shell")]
            shell: Arc::new(shell::ShellState::new(root)),
            #[cfg(winmng_feature = "monitor")]
            remote: Arc::new(remote::RemoteState::new(root)),
            templates: Arc::new(templates().unwrap()),
        }
    }

    #[tokio::test]
    async fn public_pages_errors_and_removed_routes_keep_http_contracts() {
        let root = std::env::temp_dir().join(format!("winmng-ui-{}", random_id()));
        std::fs::create_dir_all(root.join("modules")).unwrap();
        std::fs::write(
            root.join("pass.hash"),
            "pbkdf2:sha256:1$salt$120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b",
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = router(state(&root));
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let base = format!("http://{address}");
        let page = client
            .get(format!("{base}/login"))
            .header("accept", "text/html")
            .send()
            .await
            .unwrap();
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(page.headers()[header::CACHE_CONTROL], "no-store");
        assert!(page.text().await.unwrap().contains("login-box"));
        let asset_url = format!("{base}/static/public.css");
        let asset = client.get(&asset_url).send().await.unwrap();
        assert_eq!(asset.status(), StatusCode::OK);
        assert_eq!(
            asset.headers()[header::CACHE_CONTROL],
            "private, max-age=0, must-revalidate"
        );
        let etag = asset.headers()[header::ETAG].clone();
        assert!(!asset.bytes().await.unwrap().is_empty());
        let cached = client
            .get(&asset_url)
            .header(header::IF_NONE_MATCH, etag)
            .send()
            .await
            .unwrap();
        assert_eq!(cached.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(
            cached.headers()[header::CACHE_CONTROL],
            "private, max-age=0, must-revalidate"
        );
        assert!(cached.bytes().await.unwrap().is_empty());
        let wrong = client
            .post(format!("{base}/login"))
            .header("content-type", "application/x-www-form-urlencoded")
            .body("password=incorrect")
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status(), StatusCode::OK);
        let html = wrong.text().await.unwrap();
        assert!(html.contains("Incorrect password."));
        assert!(html.contains("aria-invalid=\"true\""));
        assert!(!html.contains("value=\"incorrect\""));
        let login = client
            .post(format!("{base}/login"))
            .header("content-type", "application/x-www-form-urlencoded")
            .body("password=password")
            .send()
            .await
            .unwrap();
        let cookie = login.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        for path in ["/missing-page", "/a/%3Cscript%3E"] {
            let response = client
                .get(format!("{base}{path}"))
                .header("accept", "text/html")
                .header("cookie", &cookie)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            assert_eq!(
                response.headers()[header::X_CONTENT_TYPE_OPTIONS],
                "nosniff"
            );
            assert!(
                response
                    .text()
                    .await
                    .unwrap()
                    .contains("public-error-code\">404")
            );
        }
        for (feature, path, api) in [
            ("dashboard", "/", "/api/processes"),
            ("files", "/file_manager", "/api/files/drives"),
            ("shell", "/shell", "/api/shell/sessions"),
            ("monitor", "/monitor", "/api/monitor/list"),
            ("modules", "/app_modules", "/api/modules/list"),
            ("settings", "/settings", "/api/server/settings"),
        ] {
            if builtins::enabled(feature) {
                continue;
            }
            let response = client
                .get(format!("{base}{path}"))
                .header("cookie", &cookie)
                .send()
                .await
                .unwrap();
            if path == "/" {
                if builtins::SECTIONS.is_empty() {
                    assert_eq!(response.status(), StatusCode::OK);
                } else {
                    assert_eq!(response.status(), StatusCode::SEE_OTHER);
                    assert_eq!(response.headers()[header::LOCATION], builtins::home());
                }
            } else {
                assert_eq!(response.status(), StatusCode::NOT_FOUND, "{feature}");
            }
            let response = client
                .get(format!("{base}{api}"))
                .header("cookie", &cookie)
                .header("accept", "text/html")
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{api}");
            assert_eq!(
                response.json::<serde_json::Value>().await.unwrap()["error"],
                "Route not found"
            );
        }
        let denied = client
            .post(format!("{base}/login"))
            .header("origin", "https://other.example")
            .header("accept", "text/html")
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        assert!(
            denied
                .text()
                .await
                .unwrap()
                .contains("public-error-code\">403")
        );
        let invalid = client
            .post(format!("{base}/login"))
            .header("content-type", "application/x-www-form-urlencoded")
            .header("accept", "text/html")
            .body(format!("password={}", "x".repeat(4100)))
            .send()
            .await
            .unwrap();
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
        assert!(
            invalid
                .text()
                .await
                .unwrap()
                .contains("public-error-code\">400")
        );
        let method = client
            .delete(format!("{base}/login"))
            .header("accept", "text/html")
            .send()
            .await
            .unwrap();
        assert_eq!(method.status(), StatusCode::METHOD_NOT_ALLOWED);
        let allowed = method.headers()[header::ALLOW].to_str().unwrap();
        assert!(allowed.split(',').any(|method| method.trim() == "GET"));
        assert!(allowed.split(',').any(|method| method.trim() == "POST"));
        assert!(
            method
                .text()
                .await
                .unwrap()
                .contains("public-error-code\">405")
        );
        let api = client
            .get(format!("{base}/api/unknown"))
            .header("accept", "text/html")
            .send()
            .await
            .unwrap();
        assert_eq!(api.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            api.json::<serde_json::Value>().await.unwrap()["error"],
            "Not authenticated"
        );
        server.abort();
        let _ = server.await;
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ui_source_fixtures() {
        let Ok(directory) = std::env::var("WINMNG_UI_FIXTURE_DIR") else {
            return;
        };
        let output = std::path::Path::new(&directory);
        std::fs::create_dir_all(output).unwrap();
        let environment = templates().unwrap();
        let fixtures = vec![
            (
                "login.html",
                "login.html",
                context! { setup_required => false, messages => Vec::<String>::new() },
            ),
            (
                "setup.html",
                "login.html",
                context! { setup_required => true, messages => Vec::<String>::new() },
            ),
            (
                "wrong-password.html",
                "login.html",
                context! { setup_required => false, messages => vec!["Incorrect password.", "<script>alert('unsafe')</script>"] },
            ),
            (
                "error404.html",
                "error.html",
                context! { status => 404, title => "We couldn't find that page", message => "The page may have moved. <script>alert('unsafe')</script>", home_url => builtins::home(), action_label => "Go home" },
            ),
            (
                "error500.html",
                "error.html",
                context! { status => 500, title => "Something went wrong", message => "The server couldn't finish this request. <img src=x onerror=\"window.__uiEscaped=true\">", home_url => builtins::home(), action_label => "Go home" },
            ),
        ];
        #[cfg(winmng_feature = "monitor")]
        let fixtures = {
            let mut fixtures = fixtures;
            fixtures.push(("monitor.html", "monitor.html", context! {}));
            fixtures
        };
        #[cfg(winmng_feature = "files")]
        let fixtures = {
            let mut fixtures = fixtures;
            fixtures.push(("file_manager.html", "file_manager.html", context! {}));
            fixtures
        };
        for (file, template, data) in fixtures {
            let html = environment
                .get_template(template)
                .unwrap()
                .render(data)
                .unwrap();
            assert!(!html.contains("<script>alert('unsafe')</script>"));
            std::fs::write(output.join(file), html).unwrap();
        }
    }

    #[test]
    fn feature_registry_matches_templates_and_navigation() {
        let environment = templates().unwrap();
        let html = environment
            .get_template("base.html")
            .unwrap()
            .render(context! {})
            .unwrap();
        for section in builtins::sections() {
            assert!(
                html.contains(&format!("data-section=\"{}\"", section.id))
                    || html.contains(&format!("data-section-path=\"{}\"", section.path)),
                "{}",
                section.id
            );
            assert!(builtins::enabled(section.id));
        }
        assert!(!builtins::enabled("unknown"));
        if !builtins::enabled("settings") {
            assert!(!html.contains("href=\"/settings\""));
        }
        for (feature, template, name) in [
            ("dashboard", "index.html", "Task Manager"),
            ("files", "file_manager.html", "File Manager"),
            ("shell", "shell.html", "Console"),
            ("monitor", "monitor.html", "Monitor"),
            ("modules", "app_modules.html", "Module Store"),
            ("modules", "app_module_detail.html", "Module"),
            ("settings", "settings.html", "Settings"),
        ] {
            if !builtins::enabled(feature) {
                assert!(environment.get_template(template).is_err());
                continue;
            }
            let html = environment
                .get_template(template)
                .unwrap()
                .render(context! { module_id => "preview" })
                .unwrap();
            assert!(
                html.contains(&format!("<title>WinMNG {name}</title>")),
                "{template} title"
            );
            assert!(
                html.contains(&format!(
                    "title=\"WinMNG {name}\">WinMNG <span class=\"nav-current-section\">{name}</span>"
                )),
                "{template} header"
            );
            assert!(!html.contains("class=\"brand-mark\""), "{template}");
        }
    }
}

#[cfg(all(
    test,
    winmng_feature = "dashboard",
    winmng_feature = "files",
    winmng_feature = "shell",
    winmng_feature = "monitor",
    winmng_feature = "modules",
    winmng_feature = "settings"
))]
mod integration_tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    struct TestRoot(PathBuf);
    impl TestRoot {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("winmng-integration-{}", random_id()));
            std::fs::create_dir_all(root.join("modules")).unwrap();
            std::fs::write(root.join("pass.hash"),"pbkdf2:sha256:1$salt$120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b").unwrap();
            Self(root)
        }
        fn state(&self) -> AppState {
            let root = &self.0;
            AppState {
                root: root.clone(),
                secure_cookies: false,
                auth: Arc::new(auth::AuthState::new(root).unwrap()),
                #[cfg(winmng_feature = "files")]
                files: Arc::new(files::FilesState::new(root)),
                #[cfg(winmng_feature = "modules")]
                modules: Arc::new(modules::ModulesState::new(root)),
                #[cfg(winmng_feature = "shell")]
                shell: Arc::new(shell::ShellState::new(root)),
                #[cfg(winmng_feature = "dashboard")]
                system: Arc::new(system::SystemState::new(root)),
                #[cfg(winmng_feature = "monitor")]
                remote: Arc::new(remote::RemoteState::new(root)),
                templates: Arc::new(templates().unwrap()),
            }
        }
    }
    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn unchanged_jinja_templates_render_and_escape_module_id() {
        let root = TestRoot::new();
        let state = root.state();
        for page in [
            "index.html",
            "file_manager.html",
            "shell.html",
            "monitor.html",
            "settings.html",
            "app_modules.html",
        ] {
            let html = render(&state, page, context! {}).unwrap().0;
            assert!(!html.contains("{%"), "{page}");
            assert!(!html.contains("{{ url_for"));
            assert!(html.contains("style.css"), "{page}");
        }
        let module_id = "<script>\"x;\"</script>";
        let html = render(
            &state,
            "app_module_detail.html",
            context! {module_id=>module_id},
        )
        .unwrap()
        .0;
        assert!(!html.contains(module_id));
        let module_id_json = html
            .split_once("const moduleId = ")
            .unwrap()
            .1
            .lines()
            .next()
            .unwrap()
            .trim_end()
            .strip_suffix(';')
            .unwrap();
        assert!(!module_id_json.contains('<'));
        assert!(!module_id_json.contains('>'));
        assert_eq!(
            serde_json::from_str::<String>(module_id_json).unwrap(),
            module_id
        );
        let html = render(
            &state,
            "login.html",
            context! {messages=>vec!["Mật khẩu không đúng!"]},
        )
        .unwrap()
        .0;
        assert!(html.contains("Mật khẩu không đúng!"));
    }

    #[tokio::test]
    async fn authenticated_http_upload_and_terminal_websocket() {
        use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};
        let root = TestRoot::new();
        let state = root.state();
        let shell = state.shell.clone();
        let modules = state.modules.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                router(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap()
        });
        let base = format!("http://{addr}");
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        for path in [
            "/api/processes",
            "/api/files/drives",
            "/api/modules/list",
            "/api/shell/sessions",
            "/ws/metrics",
            "/ws/rdp",
            "/ws/shell",
        ] {
            assert_eq!(
                http.get(format!("{base}{path}"))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::UNAUTHORIZED,
                "{path}"
            );
        }
        let response = http
            .post(format!("{base}/login"))
            .header("content-type", "application/x-www-form-urlencoded")
            .body("password=password")
            .send()
            .await
            .unwrap();
        assert!(response.status().is_redirection());
        let set_cookie = response.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .to_string();
        assert!(set_cookie.contains("HttpOnly"));
        assert!(set_cookie.contains("SameSite=Strict"));
        let cookie = set_cookie.split(';').next().unwrap();
        for path in ["/", "/file_manager", "/shell", "/monitor", "/app_modules"] {
            let response = http
                .get(format!("{base}{path}"))
                .header("cookie", cookie)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert!(!response.text().await.unwrap().contains("{%"));
        }
        assert_eq!(
            http.post(format!("{base}/api/shell/sessions"))
                .header("cookie", cookie)
                .header("origin", "https://evil.example")
                .json(&json!({}))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        let boundary = "winmng-stream-test";
        let mut multipart=format!("--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"big.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n").into_bytes();
        let content = vec![0x5au8; 3 * 1024 * 1024];
        multipart.extend_from_slice(&content);
        multipart.extend_from_slice(format!("\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"path\"\r\n\r\n{}\r\n--{boundary}--\r\n",root.0.display()).as_bytes());
        let response = http
            .post(format!("{base}/api/files/upload"))
            .header("cookie", cookie)
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(multipart)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{text}");
        assert_eq!(
            std::fs::metadata(root.0.join("big.bin")).unwrap().len(),
            content.len() as u64
        );
        let response = http
            .get(format!("{base}/api/files/download"))
            .query(&[("path", root.0.join("big.bin").to_str().unwrap())])
            .header("cookie", cookie)
            .header("range", "bytes=10-19")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.bytes().await.unwrap().as_ref(), &[0x5au8; 10]);
        let response = http
            .post(format!("{base}/api/shell/sessions"))
            .header("cookie", cookie)
            .json(&json!({"type":"user"}))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let session: serde_json::Value = response.json().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{session}");
        let id = session["id"].as_str().unwrap();
        let mut request = format!("ws://{addr}/ws/shell?sid={id}")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("cookie", cookie.parse().unwrap());
        let (mut ws, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        #[cfg(windows)]
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            // ConPTY needs the terminal's cursor-position response before CMD
            // starts reading commands. Follow the same exchange as xterm.
            let mut startup = String::new();
            let mut cursor_reports = 0;
            while let Some(Ok(message)) = ws.next().await {
                if let Message::Text(text) = message {
                    startup.push_str(&text);
                    let queries = startup.matches("\x1b[6n").count();
                    for _ in cursor_reports..queries {
                        ws.send(Message::Text("\x1b[1;1R".into())).await.unwrap();
                    }
                    cursor_reports = queries;
                    if startup.contains('>') {
                        break;
                    }
                }
            }
            assert!(startup.contains('>'), "CMD startup output: {startup}");
        })
        .await
        .unwrap();
        ws.send(Message::Text("\x01110;30".into())).await.unwrap();
        let expected = "winmng-tiếng Việt-đường dẫn-😀";
        #[cfg(unix)]
        let command = format!(
            "printf '{}\\n'\r",
            expected
                .as_bytes()
                .iter()
                .map(|byte| format!("\\{byte:03o}"))
                .collect::<String>()
        );
        #[cfg(not(unix))]
        let command = format!(
            "chcp 65001 >nul\recho {expected}>winmng-unicode-test.txt\rtype winmng-unicode-test.txt\r"
        );
        // On Unix the expected text is absent from the echoed command. A match
        // therefore verifies decoded PTY output rather than just local echo.
        // Windows additionally verifies the UTF-8 file written by CMD and its
        // output from `type`, after the one occurrence in the echoed input.
        ws.send(Message::Text(command.into())).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            let mut buffer = String::new();
            #[cfg(windows)]
            let mut cursor_reports = 0;
            let required_matches = if cfg!(windows) { 2 } else { 1 };
            while let Some(Ok(msg)) = ws.next().await {
                if let Message::Text(s) = msg {
                    buffer.push_str(&s);
                    #[cfg(windows)]
                    {
                        let queries = buffer.matches("\x1b[6n").count();
                        for _ in cursor_reports..queries {
                            ws.send(Message::Text("\x1b[1;1R".into())).await.unwrap();
                        }
                        cursor_reports = queries;
                    }
                    if buffer.matches(expected).count() >= required_matches {
                        break;
                    }
                }
            }
            assert!(
                buffer.matches(expected).count() >= required_matches,
                "terminal output: {buffer}"
            );
        })
        .await
        .unwrap();
        #[cfg(windows)]
        assert_eq!(
            std::fs::read_to_string(root.0.join("winmng-unicode-test.txt"))
                .unwrap()
                .trim_end_matches(['\r', '\n']),
            expected
        );
        ws.close(None).await.unwrap();
        assert_eq!(
            http.delete(format!("{base}/api/shell/sessions/{id}"))
                .header("cookie", cookie)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert!(
            http.get(format!("{base}/logout"))
                .header("cookie", cookie)
                .send()
                .await
                .unwrap()
                .status()
                .is_redirection()
        );
        assert_eq!(
            http.get(format!("{base}/api/modules/list"))
                .header("cookie", cookie)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        #[cfg(winmng_feature = "shell")]
        shell.shutdown();
        #[cfg(winmng_feature = "modules")]
        modules.shutdown().await;
        server.abort();
    }
}
