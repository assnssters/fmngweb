use crate::{ApiError, AppState};
use axum::{
    extract::{ConnectInfo, Form, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    io::{self, IsTerminal, Write},
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Prompt for a first-run password when the process has an interactive
/// terminal. This is intentionally opt-in: Windows services and other
/// non-interactive launches return a clear error instead of hanging on stdin.
#[allow(dead_code)]
pub fn setup_password_interactive(root: &Path) -> Result<bool, Box<dyn std::error::Error>> {
    if root.join("pass.hash").try_exists()? {
        return Ok(false);
    }
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("No password is configured. Start with an interactive terminal or open the web setup page.".into());
    }
    let mut first = String::new();
    let mut confirm = String::new();
    eprint!("Create WinMNG password: ");
    io::stderr().flush()?;
    io::stdin().read_line(&mut first)?;
    eprint!("Confirm password: ");
    io::stderr().flush()?;
    io::stdin().read_line(&mut confirm)?;
    let first = first.trim_end_matches(['\r', '\n']);
    let confirm = confirm.trim_end_matches(['\r', '\n']);
    if first != confirm {
        return Err("Passwords do not match".into());
    }
    save_password_once(root, first)
        .map(|_| true)
        .map_err(|error| error.into())
}
use subtle::ConstantTimeEq;

const TTL: Duration = Duration::from_secs(12 * 60 * 60);
const SESSION_CAP: usize = 1024;
const COOKIE: &str = "winmng_session";
/// Login throttling shared by the manager and the relay admin login.
const ATTEMPT_WINDOW: Duration = Duration::from_secs(60);
const ATTEMPT_MAX: u32 = 10;
const ATTEMPT_CAP: usize = 4096;

/// Per-IP brute-force limiter with a sliding window and a bounded table.
/// Failed attempts are counted per address; a successful login clears the
/// address. When the table is full the oldest bucket is evicted instead of
/// locking out new clients (many distinct IPs behind a public relay).
pub struct AttemptLimiter {
    attempts: Mutex<HashMap<IpAddr, (Instant, u32)>>,
    max_attempts: u32,
    window: Duration,
    cap: usize,
}

impl AttemptLimiter {
    pub fn new(max_attempts: u32, window: Duration, cap: usize) -> Self {
        Self {
            attempts: Mutex::new(HashMap::new()),
            max_attempts,
            window,
            cap,
        }
    }
    /// Count one attempt from `ip`; returns false once it exceeds the limit
    /// inside the current window.
    pub fn allow(&self, ip: IpAddr) -> bool {
        let mut attempts = self.attempts.lock().unwrap();
        let now = Instant::now();
        attempts.retain(|_, (t, _)| now.duration_since(*t) < self.window);
        if attempts.len() >= self.cap
            && !attempts.contains_key(&ip)
            && let Some(oldest) = attempts
                .iter()
                .min_by_key(|(_, (t, _))| *t)
                .map(|(key, _)| *key)
        {
            attempts.remove(&oldest);
        }
        let item = attempts.entry(ip).or_insert((now, 0));
        item.1 += 1;
        item.1 <= self.max_attempts
    }
    /// Forget an address, typically after a successful login.
    pub fn clear(&self, ip: IpAddr) {
        self.attempts.lock().unwrap().remove(&ip);
    }
}

pub struct AuthState {
    hash: Mutex<Option<String>>,
    setup_lock: Arc<tokio::sync::Mutex<()>>,
    sessions: Mutex<HashMap<String, Instant>>,
    attempts: AttemptLimiter,
    crypto: Arc<tokio::sync::Semaphore>,
}
impl AuthState {
    pub fn new(root: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let path = root.join("pass.hash");
        let hash = match std::fs::read_to_string(path) {
            Ok(hash) => {
                let hash = hash.trim().to_string();
                if !hash.starts_with("scrypt:") && !hash.starts_with("pbkdf2:sha256:") {
                    return Err("Unsupported password hash format".into());
                }
                Some(hash)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        Ok(Self {
            hash: Mutex::new(hash),
            setup_lock: Arc::new(tokio::sync::Mutex::new(())),
            sessions: Mutex::new(HashMap::new()),
            attempts: AttemptLimiter::new(ATTEMPT_MAX, ATTEMPT_WINDOW, ATTEMPT_CAP),
            crypto: Arc::new(tokio::sync::Semaphore::new(1)),
        })
    }
    fn valid(&self, headers: &HeaderMap) -> bool {
        let Some(token) = cookie(headers) else {
            return false;
        };
        let Ok(mut sessions) = self.sessions.lock() else {
            return false;
        };
        match sessions.get(token) {
            Some(t) if t.elapsed() < TTL => true,
            _ => {
                sessions.remove(token);
                false
            }
        }
    }
    fn allow_attempt(&self, ip: IpAddr) -> bool {
        self.attempts.allow(ip)
    }

    fn password_configured(&self) -> bool {
        self.hash.lock().is_ok_and(|hash| hash.is_some())
    }
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .map(str::trim)
        .find_map(|p| p.strip_prefix("winmng_session="))
}
fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
        return false;
    };
    origin == format!("http://{host}") || origin == format!("https://{host}")
}
pub async fn guard(State(s): State<AppState>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let is_ws = req
        .headers()
        .get(header::UPGRADE)
        .is_some_and(|v| v == "websocket");
    if (is_ws
        || !matches!(
            *req.method(),
            axum::http::Method::GET | axum::http::Method::HEAD | axum::http::Method::OPTIONS
        ))
        && !same_origin(req.headers())
    {
        return ApiError(StatusCode::FORBIDDEN, "Cross-origin request denied".into())
            .into_response();
    }
    let public = path == "/login" || path.starts_with("/static/");
    if !public && !s.auth.valid(req.headers()) {
        if path.starts_with("/api/") || path.starts_with("/ws/") {
            return ApiError(StatusCode::UNAUTHORIZED, "Not authenticated".into()).into_response();
        }
        return Redirect::to("/login").into_response();
    }
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert_with(|| "no-store".parse().unwrap());
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    headers.insert("referrer-policy", "same-origin".parse().unwrap());
    response
}

pub async fn login_page(
    State(s): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    // A signed-in visitor should not see the sign-in form again.
    if s.auth.valid(&headers) {
        return Ok(Redirect::to("/").into_response());
    }
    crate::render(
        &s,
        "login.html",
        minijinja::context! {
            messages=>Vec::<String>::new(),
            setup_required=>!s.auth.password_configured(),
        },
    )
    .map(IntoResponse::into_response)
}
#[derive(Deserialize)]
pub struct LoginForm {
    password: String,
    #[serde(default)]
    confirm_password: String,
}
pub async fn login(
    State(s): State<AppState>,
    ConnectInfo(connect): ConnectInfo<SocketAddr>,
    Form(form): Form<LoginForm>,
) -> Result<Response, ApiError> {
    if form.password.len() > 4096 {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Password too long".into(),
        ));
    }
    let ip = connect.ip();
    if !s.auth.allow_attempt(ip) {
        return Err(ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many login attempts; retry after one minute".into(),
        ));
    }
    let configured_hash = s.auth.hash.lock().unwrap().clone();
    let Some(hash) = configured_hash else {
        // No length minimum: any non-empty password is accepted, and the
        // upper bound only keeps the hash input bounded.
        if form.password.is_empty() {
            return crate::render(
                &s,
                "login.html",
                minijinja::context! {
                    messages=>vec!["Enter a password."],
                    setup_required=>true,
                },
            )
            .map(IntoResponse::into_response);
        }
        if form.password != form.confirm_password {
            return crate::render(
                &s,
                "login.html",
                minijinja::context! {
                    messages=>vec!["Passwords do not match."],
                    setup_required=>true,
                },
            )
            .map(IntoResponse::into_response);
        }
        let _setup = s.auth.setup_lock.lock().await;
        if s.auth.password_configured() {
            return crate::render(
                &s,
                "login.html",
                minijinja::context! {
                    messages=>vec!["Password setup already completed. Sign in."],
                    setup_required=>false,
                },
            )
            .map(IntoResponse::into_response);
        }
        let root = s.root.clone();
        let password = form.password.clone();
        let save_permit = s.auth.crypto.clone().try_acquire_owned().map_err(|_| {
            ApiError(
                StatusCode::TOO_MANY_REQUESTS,
                "Password setup busy; retry shortly".into(),
            )
        })?;
        let result = tokio::task::spawn_blocking(move || {
            let _permit = save_permit;
            save_password_once(&root, &password)
        })
        .await
        .map_err(|_| {
            ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Password setup failed".into(),
            )
        })?;
        match result {
            Ok(hash) => *s.auth.hash.lock().unwrap() = Some(hash),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return crate::render(
                    &s,
                    "login.html",
                    minijinja::context! {
                        messages=>vec!["Password setup already completed. Sign in."],
                        setup_required=>false,
                    },
                )
                .map(IntoResponse::into_response);
            }
            Err(_) => {
                return Err(ApiError(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Unable to save password. Check the data directory permissions.".into(),
                ));
            }
        }
        drop(_setup);
        return create_session(&s, ip, s.secure_cookies);
    };
    let permit = s.auth.crypto.clone().try_acquire_owned().map_err(|_| {
        ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "Login busy; retry shortly".into(),
        )
    })?;
    let valid = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        verify(&hash, &form.password)
    })
    .await
    .unwrap_or(false);
    if !valid {
        // A wrong guess keeps the attempt counted; a valid password clears it.
        return crate::render(
            &s,
            "login.html",
            minijinja::context! {
                messages=>vec!["Incorrect password."],
                setup_required=>false,
            },
        )
        .map(IntoResponse::into_response);
    }
    s.auth.attempts.clear(ip);
    create_session(&s, ip, s.secure_cookies)
}

fn create_session(s: &AppState, ip: IpAddr, secure: bool) -> Result<Response, ApiError> {
    s.auth.attempts.clear(ip);
    let token = crate::random_id();
    {
        let mut sessions = s.auth.sessions.lock().unwrap();
        sessions.retain(|_, t| t.elapsed() < TTL);
        if sessions.len() >= SESSION_CAP
            && let Some(oldest) = sessions
                .iter()
                .min_by_key(|(_, v)| **v)
                .map(|(k, _)| k.clone())
        {
            sessions.remove(&oldest);
        }
        sessions.insert(token.clone(), Instant::now());
    }
    let mut response = Redirect::to("/").into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        format!(
            "{COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}{}",
            TTL.as_secs(),
            if secure { "; Secure" } else { "" }
        )
        .parse()
        .unwrap(),
    );
    Ok(response)
}
pub async fn logout(State(s): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(token) = cookie(&headers) {
        s.auth.sessions.lock().unwrap().remove(token);
    }
    let mut res = Redirect::to("/login").into_response();
    res.headers_mut().insert(
        header::SET_COOKIE,
        format!(
            "{COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0{}",
            if s.secure_cookies { "; Secure" } else { "" }
        )
        .parse()
        .unwrap(),
    );
    res
}

pub fn verify(hash: &str, password: &str) -> bool {
    let mut parts = hash.split('$');
    let (Some(method), Some(salt), Some(expected)) = (parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    if parts.next().is_some() || expected.len() != 128 && expected.len() != 64 {
        return false;
    }
    let mut output = vec![0u8; expected.len() / 2];
    let parameters: Vec<_> = method.split(':').collect();
    match parameters.as_slice() {
        ["scrypt", n, r, p] => {
            let (Ok(n), Ok(r), Ok(p)) = (n.parse::<u32>(), r.parse::<u32>(), p.parse::<u32>())
            else {
                return false;
            };
            if !n.is_power_of_two() || n > 131072 || r == 0 || r > 16 || p == 0 || p > 4 {
                return false;
            }
            let Ok(params) = scrypt::Params::new(n.ilog2() as u8, r, p, output.len()) else {
                return false;
            };
            if scrypt::scrypt(password.as_bytes(), salt.as_bytes(), &params, &mut output).is_err() {
                return false;
            }
        }
        ["pbkdf2", "sha256", iterations] => {
            let Ok(rounds) = iterations.parse::<u32>() else {
                return false;
            };
            if !(1..=10_000_000).contains(&rounds) {
                return false;
            }
            pbkdf2::pbkdf2_hmac::<sha2::Sha256>(
                password.as_bytes(),
                salt.as_bytes(),
                rounds,
                &mut output,
            );
        }
        _ => return false,
    }
    bool::from(crate::hex(&output).as_bytes().ct_eq(expected.as_bytes()))
}
pub fn save_password(root: &Path, password: &str) -> Result<(), Box<dyn std::error::Error>> {
    // No minimum length (an empty password is allowed): the CLI may be used to
    // clear the password. The bound only limits the hash input size.
    if password.len() > 4096 {
        return Err("Password must be at most 4096 bytes".into());
    }
    let salt = crate::random_id()[..16].to_string();
    let mut output = [0u8; 64];
    let params =
        scrypt::Params::new(15, 8, 1, 64).map_err(|e| std::io::Error::other(e.to_string()))?;
    scrypt::scrypt(password.as_bytes(), salt.as_bytes(), &params, &mut output)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let temp = root.join(format!(".pass-{}.tmp", &crate::random_id()[..16]));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    use std::io::Write;
    file.write_all(format!("scrypt:32768:8:1${salt}${}", crate::hex(&output)).as_bytes())?;
    file.sync_all()?;
    drop(file);
    if let Err(e) = std::fs::rename(&temp, root.join("pass.hash")) {
        let _ = std::fs::remove_file(&temp);
        return Err(e.into());
    }
    Ok(())
}

/// Hash a first-run password and atomically install it without replacing an
/// existing password. The returned value is the hash, never the plaintext.
fn save_password_once(root: &Path, password: &str) -> std::io::Result<String> {
    if password.is_empty() || password.len() > 4096 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Password must be 1–4096 bytes",
        ));
    }
    let salt = crate::random_id()[..16].to_string();
    let mut output = [0u8; 64];
    let params =
        scrypt::Params::new(15, 8, 1, 64).map_err(|e| std::io::Error::other(e.to_string()))?;
    scrypt::scrypt(password.as_bytes(), salt.as_bytes(), &params, &mut output)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let hash = format!("scrypt:32768:8:1${salt}${}", crate::hex(&output));
    let temp = root.join(format!(".pass-{}.tmp", &crate::random_id()[..16]));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let write_result = (|| {
        let mut file = options.open(&temp)?;
        use std::io::Write;
        file.write_all(hash.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::hard_link(&temp, root.join("pass.hash"))?;
        std::fs::remove_file(&temp)?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    Ok(hash)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn ip(n: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, n))
    }

    #[test]
    fn limiter_counts_within_window_and_expires() {
        let limiter = AttemptLimiter::new(2, Duration::from_millis(50), 16);
        assert!(limiter.allow(ip(1)));
        assert!(limiter.allow(ip(1)));
        assert!(!limiter.allow(ip(1)));
        // Other addresses are unaffected.
        assert!(limiter.allow(ip(2)));
        std::thread::sleep(Duration::from_millis(60));
        assert!(limiter.allow(ip(1)));
    }

    #[test]
    fn limiter_clear_resets_an_address() {
        let limiter = AttemptLimiter::new(1, Duration::from_secs(60), 16);
        assert!(limiter.allow(ip(1)));
        assert!(!limiter.allow(ip(1)));
        limiter.clear(ip(1));
        assert!(limiter.allow(ip(1)));
    }

    #[test]
    fn limiter_evicts_oldest_when_full() {
        let limiter = AttemptLimiter::new(1, Duration::from_secs(60), 2);
        assert!(limiter.allow(ip(1)));
        assert!(limiter.allow(ip(2)));
        // Full: a new address evicts the oldest bucket rather than being
        // locked out, and evicted addresses start over.
        assert!(limiter.allow(ip(3)));
        assert!(limiter.allow(ip(1)));
        // The newest bucket survived, so it is still limited.
        assert!(!limiter.allow(ip(3)));
    }

    #[test]
    fn werkzeug_password_compatibility() {
        let hash =
            "pbkdf2:sha256:1$salt$120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b";
        assert!(verify(hash, "password"));
        assert!(!verify(hash, "wrong"));
        let mut out = [0; 64];
        scrypt::scrypt(
            b"password",
            b"salt",
            &scrypt::Params::new(10, 8, 1, 64).unwrap(),
            &mut out,
        )
        .unwrap();
        let hash = format!("scrypt:1024:8:1$salt${}", crate::hex(&out));
        assert!(verify(&hash, "password"));
        assert!(!verify(&hash, "wrong"));
        assert!(!verify("scrypt:99999999:8:1$salt$abcd", "password"));
    }
    #[test]
    fn cookies_expire_and_logout_removes_server_session() {
        let auth = AuthState {
            hash: Mutex::new(Some(String::new())),
            setup_lock: Arc::new(tokio::sync::Mutex::new(())),
            sessions: Mutex::new(HashMap::new()),
            attempts: AttemptLimiter::new(ATTEMPT_MAX, ATTEMPT_WINDOW, ATTEMPT_CAP),
            crypto: Arc::new(tokio::sync::Semaphore::new(1)),
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            "other=1; winmng_session=abc".parse().unwrap(),
        );
        assert!(!auth.valid(&headers));
        auth.sessions
            .lock()
            .unwrap()
            .insert("abc".into(), Instant::now());
        assert!(auth.valid(&headers));
        auth.sessions
            .lock()
            .unwrap()
            .insert("abc".into(), Instant::now() - TTL);
        assert!(!auth.valid(&headers));
        assert!(auth.sessions.lock().unwrap().is_empty());
    }

    #[test]
    fn missing_password_allows_first_run_and_setup_does_not_overwrite() {
        let root = std::env::temp_dir().join(format!("winmng-auth-{}", crate::random_id()));
        std::fs::create_dir_all(&root).unwrap();
        let auth = AuthState::new(&root).unwrap();
        assert!(!auth.password_configured());
        let hash = save_password_once(&root, "correct-horse-battery").unwrap();
        assert!(verify(&hash, "correct-horse-battery"));
        assert!(std::fs::read_to_string(root.join("pass.hash")).is_ok());
        assert!(AuthState::new(&root).unwrap().password_configured());
        assert_eq!(
            save_password_once(&root, "another-correct-password")
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::AlreadyExists
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn password_length_has_no_low_minimum() {
        // save_password_once refuses to replace an existing password, so each
        // first-run check gets its own temporary data directory.
        let setup = |password: &str| {
            let root = std::env::temp_dir().join(format!("winmng-auth-{}", crate::random_id()));
            std::fs::create_dir_all(&root).unwrap();
            let result = save_password_once(&root, password);
            let hash = std::fs::read_to_string(root.join("pass.hash")).ok();
            std::fs::remove_dir_all(root).unwrap();
            (result, hash)
        };
        // A 1-character first-run password is accepted (only the size bound applies).
        let (hash, stored) = setup("a");
        assert_eq!(stored.as_deref(), Some(hash.unwrap().as_str()));
        assert!(verify(&stored.unwrap(), "a"));
        // A 300-character first-run password round-trips too.
        let long = "p".repeat(300);
        let (hash, stored) = setup(&long);
        assert!(verify(&hash.unwrap(), &long));
        assert!(stored.is_some());
        // Exactly 4096 bytes is the largest accepted password.
        assert!(setup(&"m".repeat(4096)).0.is_ok());
        assert!(setup(&"m".repeat(4097)).0.is_err());
        // An empty first-run password is not a password.
        assert!(setup("").0.is_err());
        // The CLI update path accepts short and empty passwords and keeps the
        // 4096-byte upper bound.
        let root = std::env::temp_dir().join(format!("winmng-auth-{}", crate::random_id()));
        std::fs::create_dir_all(&root).unwrap();
        save_password(&root, "").unwrap();
        assert!(verify(
            &std::fs::read_to_string(root.join("pass.hash")).unwrap(),
            ""
        ));
        save_password(&root, "ab").unwrap();
        assert!(save_password(&root, &"x".repeat(4096)).is_ok());
        assert!(save_password(&root, &"x".repeat(4097)).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn websocket_and_post_origin_validation() {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "localhost:8080".parse().unwrap());
        h.insert(header::ORIGIN, "http://localhost:8080".parse().unwrap());
        assert!(same_origin(&h));
        h.insert(header::ORIGIN, "https://evil.example".parse().unwrap());
        assert!(!same_origin(&h));
    }
}
