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
    future::Future,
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
const ATTEMPT_LOCKOUT: Duration = Duration::from_secs(120);
const ATTEMPT_MAX: u32 = 5;
const ATTEMPT_CAP: usize = 4096;

pub const LOGIN_LOCKED_MESSAGE: &str =
    "Too many incorrect passwords. Try again when the countdown ends.";

struct LoginFailures {
    count: u32,
    updated: Instant,
    locked_until: Option<Instant>,
}

impl LoginFailures {
    fn expires(&self, lockout: Duration) -> Instant {
        self.locked_until.unwrap_or(self.updated + lockout)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum LoginResult {
    Valid,
    Incorrect,
    Locked(Duration),
}

/// Bounded per-peer-IP failed-password counters. Five failures lock the address
/// for a full two minutes starting at the fifth failure, not the first attempt.
/// Requests during a lock never extend it; success or expiry resets the count.
/// Incomplete counters expire after two minutes without a failed verification.
/// Active entries are not evicted by other addresses to reopen a locked bucket.
pub struct AttemptLimiter {
    attempts: Mutex<HashMap<IpAddr, LoginFailures>>,
    max_attempts: u32,
    lockout: Duration,
    cap: usize,
}

impl Default for AttemptLimiter {
    fn default() -> Self {
        Self::new(ATTEMPT_MAX, ATTEMPT_LOCKOUT, ATTEMPT_CAP)
    }
}

impl AttemptLimiter {
    fn new(max_attempts: u32, lockout: Duration, cap: usize) -> Self {
        assert!(max_attempts > 0 && !lockout.is_zero() && cap > 0);
        Self {
            attempts: Mutex::new(HashMap::new()),
            max_attempts,
            lockout,
            cap,
        }
    }

    pub fn retry_after(&self, ip: IpAddr) -> Option<Duration> {
        let mut attempts = self.attempts.lock().unwrap();
        // Sample after acquiring the mutex: a concurrent fifth failure may
        // otherwise publish a deadline later than this call's old timestamp,
        // producing an impossible rounded Retry-After of 121 seconds.
        self.retry_after_locked(&mut attempts, ip, Instant::now())
    }

    #[cfg(test)]
    fn retry_after_at(&self, ip: IpAddr, now: Instant) -> Option<Duration> {
        let mut attempts = self.attempts.lock().unwrap();
        self.retry_after_locked(&mut attempts, ip, now)
    }

    fn retry_after_locked(
        &self,
        attempts: &mut HashMap<IpAddr, LoginFailures>,
        ip: IpAddr,
        now: Instant,
    ) -> Option<Duration> {
        attempts.retain(|_, entry| entry.expires(self.lockout) > now);
        if let Some(entry) = attempts.get(&ip) {
            return entry.locked_until.map(|until| until.duration_since(now));
        }
        if attempts.len() >= self.cap {
            // Fail closed rather than letting a full table evict an active lock.
            // Return the next expiry so admission resumes automatically.
            return attempts
                .values()
                .map(|entry| entry.expires(self.lockout).duration_since(now))
                .min();
        }
        None
    }

    fn failure(&self, ip: IpAddr) -> Option<Duration> {
        let mut attempts = self.attempts.lock().unwrap();
        self.failure_locked(&mut attempts, ip, Instant::now())
    }

    #[cfg(test)]
    fn failure_at(&self, ip: IpAddr, now: Instant) -> Option<Duration> {
        let mut attempts = self.attempts.lock().unwrap();
        self.failure_locked(&mut attempts, ip, now)
    }

    fn failure_locked(
        &self,
        attempts: &mut HashMap<IpAddr, LoginFailures>,
        ip: IpAddr,
        now: Instant,
    ) -> Option<Duration> {
        attempts.retain(|_, entry| entry.expires(self.lockout) > now);
        if !attempts.contains_key(&ip) && attempts.len() >= self.cap {
            return attempts
                .values()
                .map(|entry| entry.expires(self.lockout).duration_since(now))
                .min();
        }
        let entry = attempts.entry(ip).or_insert(LoginFailures {
            count: 0,
            updated: now,
            locked_until: None,
        });
        if let Some(until) = entry.locked_until {
            return Some(until.duration_since(now));
        }
        entry.count = entry.count.saturating_add(1).min(self.max_attempts);
        entry.updated = now;
        if entry.count >= self.max_attempts {
            entry.locked_until = Some(now + self.lockout);
            Some(self.lockout)
        } else {
            None
        }
    }

    /// Run inside the serialized password-verification worker, including its
    /// outcome accounting. Dropping the HTTP request must not discard a failed
    /// verification, and busy/rejected requests must not consume password tries.
    pub fn verify_password(&self, ip: IpAddr, hash: &str, password: &str) -> LoginResult {
        if let Some(wait) = self.retry_after(ip) {
            return LoginResult::Locked(wait);
        }
        if verify(hash, password) {
            self.attempts.lock().unwrap().remove(&ip);
            LoginResult::Valid
        } else if let Some(wait) = self.failure(ip) {
            LoginResult::Locked(wait)
        } else {
            LoginResult::Incorrect
        }
    }
}

pub fn retry_after_seconds(wait: Duration) -> u64 {
    wait.as_secs() + u64::from(wait.subsec_nanos() != 0)
}

pub fn login_locked_response(wait: Duration) -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(header::RETRY_AFTER, retry_after_seconds(wait).to_string())],
        axum::Json(serde_json::json!({
            "error": LOGIN_LOCKED_MESSAGE,
            "locked": true,
            "retry_after": retry_after_seconds(wait),
        })),
    )
        .into_response()
}

struct Session {
    created: Instant,
    // Only the session table owns a sender. Removal, eviction or shutdown
    // closes subscribed sockets and streams without retaining the login token.
    alive: tokio::sync::watch::Sender<()>,
}

#[derive(Clone)]
// Source-folder builds may omit every feature that upgrades WebSockets.
#[cfg_attr(
    not(any(
        winmng_feature = "dashboard",
        winmng_feature = "shell",
        winmng_feature = "monitor",
        winmng_feature = "modules"
    )),
    allow(dead_code)
)]
pub struct SessionLease {
    expires: Instant,
    alive: tokio::sync::watch::Receiver<()>,
}

#[cfg_attr(
    not(any(
        winmng_feature = "dashboard",
        winmng_feature = "shell",
        winmng_feature = "monitor",
        winmng_feature = "modules"
    )),
    allow(dead_code)
)]
impl SessionLease {
    #[cfg(test)]
    pub(crate) fn test_pair(ttl: Duration) -> (tokio::sync::watch::Sender<()>, Self) {
        let (sender, alive) = tokio::sync::watch::channel(());
        (
            sender,
            Self {
                expires: Instant::now() + ttl,
                alive,
            },
        )
    }

    pub(crate) async fn revoked(mut self) {
        if self.expires <= Instant::now() || self.alive.has_changed().is_err() {
            return;
        }
        tokio::select! {
            _ = tokio::time::sleep_until(self.expires.into()) => {},
            _ = self.alive.changed() => {},
        }
    }

    /// Cancel upgraded work on logout, session eviction or absolute expiry.
    /// Socket/connection guards must own resources so cancellation drops them.
    pub async fn run_until_revoked(self, work: impl Future<Output = ()>) {
        tokio::select! {
            biased;
            _ = self.revoked() => {},
            _ = work => {},
        }
    }
}

pub struct AuthState {
    hash: Mutex<Option<String>>,
    setup_lock: Arc<tokio::sync::Mutex<()>>,
    setup_completed: tokio::sync::Notify,
    sessions: Mutex<HashMap<String, Session>>,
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
            setup_completed: tokio::sync::Notify::new(),
            sessions: Mutex::new(HashMap::new()),
            attempts: AttemptLimiter::default(),
            crypto: Arc::new(tokio::sync::Semaphore::new(1)),
        })
    }
    fn valid(&self, headers: &HeaderMap) -> bool {
        self.session(headers).is_some()
    }

    fn session(&self, headers: &HeaderMap) -> Option<SessionLease> {
        let token = cookie(headers)?;
        let mut sessions = self.sessions.lock().ok()?;
        match sessions.get(token) {
            Some(session) if session.created.elapsed() < TTL => Some(SessionLease {
                expires: session.created + TTL,
                alive: session.alive.subscribe(),
            }),
            _ => {
                sessions.remove(token);
                None
            }
        }
    }
    pub fn password_configured(&self) -> bool {
        self.hash.lock().is_ok_and(|hash| hash.is_some())
    }

    pub async fn wait_until_password_configured(&self) {
        loop {
            let notified = self.setup_completed.notified();
            tokio::pin!(notified);
            // Register before checking to avoid a lost first-run notification.
            notified.as_mut().enable();
            if self.password_configured() {
                return;
            }
            notified.await;
        }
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
pub async fn guard(State(s): State<AppState>, mut req: Request, next: Next) -> Response {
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
    if !public {
        let Some(session) = s.auth.session(req.headers()) else {
            if path.starts_with("/api/") || path.starts_with("/ws/") {
                return ApiError(StatusCode::UNAUTHORIZED, "Not authenticated".into())
                    .into_response();
            }
            return Redirect::to("/login").into_response();
        };
        req.extensions_mut().insert(session);
    } else if path == "/login" && !s.auth.password_configured() {
        // A relay must not connect before password setup (see main). A direct
        // public listener must not let a remote visitor claim the first login.
        let local = req
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .is_some_and(|ConnectInfo(peer)| peer.ip().is_loopback());
        if !local {
            return ApiError(
                StatusCode::FORBIDDEN,
                "Initialize the administrator password locally before remote access.".into(),
            )
            .into_response();
        }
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
    ConnectInfo(connect): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    // A signed-in visitor should not see the sign-in form again.
    if s.auth.valid(&headers) {
        return Ok(Redirect::to("/").into_response());
    }
    let wait = s.auth.attempts.retry_after(connect.ip());
    render_login(
        &s,
        !s.auth.password_configured(),
        if wait.is_some() {
            vec![LOGIN_LOCKED_MESSAGE]
        } else {
            Vec::new()
        },
        wait,
    )
}

fn render_login(
    s: &AppState,
    setup_required: bool,
    messages: Vec<&str>,
    wait: Option<Duration>,
) -> Result<Response, ApiError> {
    let mut response = crate::render(
        s,
        "login.html",
        minijinja::context! {
            messages => messages,
            setup_required => setup_required,
            retry_after => wait.map(retry_after_seconds).unwrap_or(0),
        },
    )?
    .into_response();
    if let Some(wait) = wait {
        *response.status_mut() = StatusCode::TOO_MANY_REQUESTS;
        response.headers_mut().insert(
            header::RETRY_AFTER,
            retry_after_seconds(wait).to_string().parse().unwrap(),
        );
    }
    Ok(response)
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
    if form.password.len() > 4096 || form.confirm_password.len() > 4096 {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Password too long".into(),
        ));
    }
    let ip = connect.ip();
    if let Some(wait) = s.auth.attempts.retry_after(ip) {
        return render_login(&s, false, vec![LOGIN_LOCKED_MESSAGE], Some(wait));
    }
    let configured_hash = s.auth.hash.lock().unwrap().clone();
    let Some(hash) = configured_hash else {
        // No length minimum: any non-empty password is accepted, and the
        // upper bound only keeps the hash input bounded.
        if form.password.is_empty() {
            return render_login(&s, true, vec!["Enter a password."], None);
        }
        if form.password != form.confirm_password {
            return render_login(&s, true, vec!["Passwords do not match."], None);
        }
        let _setup = s.auth.setup_lock.lock().await;
        if s.auth.password_configured() {
            return render_login(
                &s,
                false,
                vec!["Password setup already completed. Sign in."],
                None,
            );
        }
        let root = s.root.clone();
        let password = form.password.clone();
        let save_permit = s.auth.crypto.clone().try_acquire_owned().map_err(|_| {
            ApiError(
                StatusCode::TOO_MANY_REQUESTS,
                "Password setup busy; retry shortly".into(),
            )
        })?;
        let auth = s.auth.clone();
        let result = tokio::task::spawn_blocking(move || {
            let _permit = save_permit;
            let result = save_password_once(&root, &password);
            if let Ok(hash) = &result {
                // Persist and publish together, even if the setup HTTP client
                // disconnects before this worker has finished.
                *auth.hash.lock().unwrap() = Some(hash.clone());
                auth.setup_completed.notify_waiters();
            }
            result
        })
        .await
        .map_err(|_| {
            ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Password setup failed".into(),
            )
        })?;
        match result {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return render_login(
                    &s,
                    false,
                    vec!["Password setup already completed. Sign in."],
                    None,
                );
            }
            Err(_) => {
                return Err(ApiError(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Unable to save password. Check the data directory permissions.".into(),
                ));
            }
        }
        drop(_setup);
        return create_session(&s, s.secure_cookies);
    };
    let permit = s.auth.crypto.clone().try_acquire_owned().map_err(|_| {
        ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "Login busy; retry shortly".into(),
        )
    })?;
    let auth = s.auth.clone();
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        auth.attempts.verify_password(ip, &hash, &form.password)
    })
    .await
    .map_err(|_| {
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to verify password. Try again shortly.".into(),
        )
    })?;
    match result {
        LoginResult::Valid => create_session(&s, s.secure_cookies),
        LoginResult::Incorrect => render_login(&s, false, vec!["Incorrect password."], None),
        LoginResult::Locked(wait) => {
            render_login(&s, false, vec![LOGIN_LOCKED_MESSAGE], Some(wait))
        }
    }
}

fn create_session(s: &AppState, secure: bool) -> Result<Response, ApiError> {
    let token = crate::random_id();
    {
        let mut sessions = s.auth.sessions.lock().unwrap();
        sessions.retain(|_, session| session.created.elapsed() < TTL);
        if sessions.len() >= SESSION_CAP
            && let Some(oldest) = sessions
                .iter()
                .min_by_key(|(_, session)| session.created)
                .map(|(k, _)| k.clone())
        {
            sessions.remove(&oldest);
        }
        sessions.insert(
            token.clone(),
            Session {
                created: Instant::now(),
                alive: tokio::sync::watch::channel(()).0,
            },
        );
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

    const TEST_HASH: &str =
        "pbkdf2:sha256:1$salt$120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b";

    #[test]
    fn fifth_failure_starts_a_full_two_minute_lock_without_extending_it() {
        let limiter = AttemptLimiter::default();
        let start = Instant::now();
        for seconds in 0..4 {
            assert_eq!(
                limiter.failure_at(ip(1), start + Duration::from_secs(seconds)),
                None
            );
        }
        // Even if the first failure was 119 seconds ago, the fifth gets a
        // complete 120-second lock, rather than the tail of the first window.
        let fifth = start + Duration::from_secs(119);
        assert_eq!(limiter.failure_at(ip(1), fifth), Some(ATTEMPT_LOCKOUT));
        assert_eq!(limiter.retry_after_at(ip(2), fifth), None);
        for elapsed in [1, 60, 119] {
            let now = fifth + Duration::from_secs(elapsed);
            let remaining = Some(Duration::from_secs(120 - elapsed));
            assert_eq!(limiter.retry_after_at(ip(1), now), remaining);
            assert_eq!(limiter.failure_at(ip(1), now), remaining);
        }
        let expiry = fifth + ATTEMPT_LOCKOUT;
        assert_eq!(limiter.retry_after_at(ip(1), expiry), None);
        assert_eq!(limiter.failure_at(ip(1), expiry), None);
        assert_eq!(limiter.attempts.lock().unwrap()[&ip(1)].count, 1);
    }

    #[test]
    fn correct_password_resets_failures_but_cannot_unlock_a_locked_address() {
        let limiter = AttemptLimiter::default();
        for _ in 0..4 {
            assert_eq!(
                limiter.verify_password(ip(1), TEST_HASH, "wrong"),
                LoginResult::Incorrect
            );
        }
        assert_eq!(
            limiter.verify_password(ip(1), TEST_HASH, "password"),
            LoginResult::Valid
        );
        assert!(!limiter.attempts.lock().unwrap().contains_key(&ip(1)));
        for _ in 0..4 {
            assert_eq!(
                limiter.verify_password(ip(1), TEST_HASH, "wrong"),
                LoginResult::Incorrect
            );
        }
        assert_eq!(
            limiter.verify_password(ip(1), TEST_HASH, "wrong"),
            LoginResult::Locked(ATTEMPT_LOCKOUT)
        );
        assert!(matches!(
            limiter.verify_password(ip(1), TEST_HASH, "password"),
            LoginResult::Locked(_)
        ));
        assert_eq!(
            limiter.verify_password(ip(2), TEST_HASH, "password"),
            LoginResult::Valid
        );
    }

    #[test]
    fn full_limiter_is_bounded_and_does_not_evict_active_locks() {
        let limiter = AttemptLimiter::new(1, ATTEMPT_LOCKOUT, 2);
        let start = Instant::now();
        assert_eq!(limiter.failure_at(ip(1), start), Some(ATTEMPT_LOCKOUT));
        assert_eq!(
            limiter.failure_at(ip(2), start + Duration::from_secs(1)),
            Some(ATTEMPT_LOCKOUT)
        );
        let now = start + Duration::from_secs(2);
        assert_eq!(
            limiter.retry_after_at(ip(3), now),
            Some(Duration::from_secs(118))
        );
        assert_eq!(
            limiter.failure_at(ip(3), now),
            Some(Duration::from_secs(118))
        );
        assert_eq!(limiter.attempts.lock().unwrap().len(), 2);
        assert_eq!(
            limiter.retry_after_at(ip(1), now),
            Some(Duration::from_secs(118))
        );
        assert_eq!(limiter.retry_after_at(ip(3), start + ATTEMPT_LOCKOUT), None);
        assert_eq!(limiter.attempts.lock().unwrap().len(), 1);
    }

    #[test]
    fn incomplete_failure_counters_expire_after_inactivity() {
        let limiter = AttemptLimiter::default();
        let start = Instant::now();
        for _ in 0..4 {
            assert_eq!(limiter.failure_at(ip(1), start), None);
        }
        assert_eq!(limiter.failure_at(ip(1), start + ATTEMPT_LOCKOUT), None);
        assert_eq!(limiter.attempts.lock().unwrap()[&ip(1)].count, 1);
    }

    #[test]
    fn retry_after_rounds_up_partial_seconds() {
        assert_eq!(retry_after_seconds(Duration::ZERO), 0);
        assert_eq!(retry_after_seconds(Duration::from_nanos(1)), 1);
        assert_eq!(retry_after_seconds(Duration::from_millis(119_001)), 120);
        assert_eq!(retry_after_seconds(ATTEMPT_LOCKOUT), 120);
    }

    #[test]
    fn retry_after_samples_time_after_a_concurrent_lock_is_published() {
        let limiter = Arc::new(AttemptLimiter::default());
        let mut attempts = limiter.attempts.lock().unwrap();
        let ready = Arc::new(std::sync::Barrier::new(2));
        let thread_limiter = limiter.clone();
        let thread_ready = ready.clone();
        let waiter = std::thread::spawn(move || {
            thread_ready.wait();
            thread_limiter.retry_after(ip(1)).unwrap()
        });
        ready.wait();
        // Keep the reader waiting while a fifth failure publishes its deadline.
        std::thread::sleep(Duration::from_millis(20));
        let now = Instant::now();
        attempts.insert(
            ip(1),
            LoginFailures {
                count: ATTEMPT_MAX,
                updated: now,
                locked_until: Some(now + ATTEMPT_LOCKOUT),
            },
        );
        drop(attempts);
        let wait = waiter.join().unwrap();
        assert!(wait <= ATTEMPT_LOCKOUT);
        assert!((1..=120).contains(&retry_after_seconds(wait)));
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
            setup_completed: tokio::sync::Notify::new(),
            sessions: Mutex::new(HashMap::new()),
            attempts: AttemptLimiter::default(),
            crypto: Arc::new(tokio::sync::Semaphore::new(1)),
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            "other=1; winmng_session=abc".parse().unwrap(),
        );
        assert!(!auth.valid(&headers));
        auth.sessions.lock().unwrap().insert(
            "abc".into(),
            Session {
                created: Instant::now(),
                alive: tokio::sync::watch::channel(()).0,
            },
        );
        assert!(auth.valid(&headers));
        auth.sessions.lock().unwrap().insert(
            "abc".into(),
            Session {
                created: Instant::now() - TTL,
                alive: tokio::sync::watch::channel(()).0,
            },
        );
        assert!(!auth.valid(&headers));
        assert!(auth.sessions.lock().unwrap().is_empty());
    }

    struct ManagerFixture {
        root: std::path::PathBuf,
        state: AppState,
        base: String,
        client: reqwest::Client,
        server: tokio::task::JoinHandle<io::Result<()>>,
    }

    impl ManagerFixture {
        async fn new(configured: bool) -> Self {
            Self::with_peer(configured, None).await
        }

        async fn with_peer(configured: bool, peer: Option<SocketAddr>) -> Self {
            let root = std::env::temp_dir().join(format!("winmng-login-{}", crate::random_id()));
            std::fs::create_dir_all(&root).unwrap();
            if configured {
                std::fs::write(root.join("pass.hash"), TEST_HASH).unwrap();
            }
            let state = crate::ui_tests::state(&root);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let mut app = crate::router(state.clone());
            if let Some(peer) = peer {
                app = app.layer(axum::Extension(ConnectInfo(peer)));
            }
            let server = tokio::spawn(crate::transport::serve(
                listener,
                app,
                None,
                std::future::pending(),
            ));
            Self {
                root,
                state,
                base,
                client: reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .unwrap(),
                server,
            }
        }

        async fn post(&self, form: &str) -> reqwest::Response {
            self.client
                .post(format!("{}/login", self.base))
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(form.to_owned())
                .send()
                .await
                .unwrap()
        }

        async fn page(&self) -> reqwest::Response {
            self.client
                .get(format!("{}/login", self.base))
                .header(header::ACCEPT, "text/html")
                .send()
                .await
                .unwrap()
        }
    }

    impl Drop for ManagerFixture {
        fn drop(&mut self) {
            self.server.abort();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[tokio::test]
    async fn manager_fifth_failure_locks_refresh_and_correct_password_then_resets() {
        let fixture = ManagerFixture::new(true).await;
        for _ in 0..4 {
            assert_eq!(
                fixture.post("password=wrong").await.status(),
                StatusCode::OK
            );
        }
        let successful = fixture.post("password=password").await;
        assert_eq!(successful.status(), StatusCode::SEE_OTHER);
        let cookie = successful.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        assert!(
            fixture
                .state
                .auth
                .attempts
                .attempts
                .lock()
                .unwrap()
                .is_empty()
        );
        for _ in 0..4 {
            assert_eq!(
                fixture.post("password=wrong").await.status(),
                StatusCode::OK
            );
        }
        let locked = fixture.post("password=wrong").await;
        assert_eq!(locked.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(locked.headers()[header::RETRY_AFTER], "120");
        assert_eq!(locked.headers()[header::CACHE_CONTROL], "no-store");
        assert!(!locked.headers().contains_key(header::SET_COOKIE));
        assert!(locked.text().await.unwrap().contains(LOGIN_LOCKED_MESSAGE));
        for response in [
            fixture.page().await,
            fixture.post("password=password").await,
        ] {
            assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            let remaining = response.headers()[header::RETRY_AFTER]
                .to_str()
                .unwrap()
                .parse::<u64>()
                .unwrap();
            assert!((1..=120).contains(&remaining));
            assert!(
                response
                    .text()
                    .await
                    .unwrap()
                    .contains(LOGIN_LOCKED_MESSAGE)
            );
        }
        // Lockout protects new logins, not a previously authenticated session.
        let signed_in = fixture
            .client
            .get(format!("{}/health", fixture.base))
            .header(header::COOKIE, cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(signed_in.status(), StatusCode::OK);
        // Unit tests cover the exact 120-second boundary without sleeping;
        // move the HTTP fixture's deadline to that boundary here.
        fixture
            .state
            .auth
            .attempts
            .attempts
            .lock()
            .unwrap()
            .get_mut(&IpAddr::V4(Ipv4Addr::LOCALHOST))
            .unwrap()
            .locked_until = Some(Instant::now());
        let page = fixture.page().await;
        assert_eq!(page.status(), StatusCode::OK);
        assert!(!page.headers().contains_key(header::RETRY_AFTER));
        assert_eq!(
            fixture.post("password=wrong").await.status(),
            StatusCode::OK
        );
        assert_eq!(
            fixture.post("password=password").await.status(),
            StatusCode::SEE_OTHER
        );
    }

    #[tokio::test]
    async fn manager_busy_invalid_and_cross_origin_requests_do_not_consume_tries() {
        let fixture = ManagerFixture::new(true).await;
        assert_eq!(
            fixture.post("").await.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            fixture
                .post(&format!("password={}", "x".repeat(4097)))
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            fixture
                .post(&format!("password=x&confirm_password={}", "x".repeat(4097)))
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            fixture
                .post(&format!("password={}", "x".repeat(33 * 1024)))
                .await
                .status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        let denied = fixture
            .client
            .post(format!("{}/login", fixture.base))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::ORIGIN, "https://other.example")
            .body("password=wrong")
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        let permit = fixture
            .state
            .auth
            .crypto
            .clone()
            .acquire_owned()
            .await
            .unwrap();
        let busy =
            futures_util::future::join_all((0..16).map(|_| fixture.post("password=wrong"))).await;
        for response in busy {
            assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            assert!(!response.headers().contains_key(header::RETRY_AFTER));
            let body = response.json::<serde_json::Value>().await.unwrap();
            assert_eq!(body["error"], "Login busy; retry shortly");
            assert!(body.get("locked").is_none());
        }
        drop(permit);
        assert!(
            fixture
                .state
                .auth
                .attempts
                .attempts
                .lock()
                .unwrap()
                .is_empty()
        );
        for _ in 0..4 {
            assert_eq!(
                fixture.post("password=wrong").await.status(),
                StatusCode::OK
            );
        }
        assert_eq!(
            fixture.post("password=wrong").await.status(),
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    #[tokio::test]
    async fn concurrent_manager_failures_cannot_admit_more_than_five_verifications() {
        let fixture = ManagerFixture::new(true).await;
        let mut incorrect = 0;
        let mut locked = false;
        for _ in 0..5 {
            let batch =
                futures_util::future::join_all((0..12).map(|_| fixture.post("password=wrong")))
                    .await;
            for response in batch {
                if response.status() == StatusCode::OK {
                    incorrect += 1;
                } else {
                    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
                    locked |= response.headers().contains_key(header::RETRY_AFTER);
                }
            }
            if locked {
                break;
            }
        }
        assert!(locked);
        assert_eq!(incorrect, 4);
        assert_eq!(
            fixture.post("password=password").await.status(),
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    #[tokio::test]
    async fn session_lease_revokes_idle_work_on_removal_and_absolute_expiry() {
        let (alive, lease) = SessionLease::test_pair(TTL);
        let task = tokio::spawn(lease.run_until_revoked(std::future::pending()));
        drop(alive);
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();

        let (_alive, lease) = SessionLease::test_pair(Duration::from_millis(20));
        tokio::time::timeout(
            Duration::from_secs(1),
            lease.run_until_revoked(std::future::pending()),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn first_run_local_setup_publishes_password_before_relays_can_start() {
        let fixture = ManagerFixture::new(false).await;
        assert_eq!(fixture.page().await.status(), StatusCode::OK);
        assert!(!fixture.state.auth.password_configured());
        let auth = fixture.state.auth.clone();
        let ready = tokio::spawn(async move { auth.wait_until_password_configured().await });
        assert!(!ready.is_finished());
        for _ in 0..6 {
            assert_eq!(
                fixture.post("password=a&confirm_password=b").await.status(),
                StatusCode::OK
            );
        }
        assert!(!ready.is_finished());
        let setup = fixture.post("password=a&confirm_password=a").await;
        assert_eq!(setup.status(), StatusCode::SEE_OTHER);
        tokio::time::timeout(Duration::from_secs(1), ready)
            .await
            .unwrap()
            .unwrap();
        assert!(fixture.state.auth.password_configured());
        assert_eq!(
            fixture.post("password=a").await.status(),
            StatusCode::SEE_OTHER
        );
    }

    #[tokio::test]
    async fn remote_first_run_cannot_claim_password_or_spoof_local_forwarded_headers() {
        let fixture = ManagerFixture::with_peer(false, Some(SocketAddr::new(ip(1), 12345))).await;
        assert_eq!(fixture.page().await.status(), StatusCode::FORBIDDEN);
        let setup = fixture
            .client
            .post(format!("{}/login", fixture.base))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("x-forwarded-for", "127.0.0.1")
            .header("x-real-ip", "127.0.0.1")
            .body("password=a&confirm_password=a")
            .send()
            .await
            .unwrap();
        assert_eq!(setup.status(), StatusCode::FORBIDDEN);
        assert!(!setup.headers().contains_key(header::SET_COOKIE));
        assert!(!fixture.state.auth.password_configured());
        assert!(!fixture.root.join("pass.hash").exists());
    }

    #[cfg(winmng_feature = "dashboard")]
    async fn metrics_ws(
        fixture: &ManagerFixture,
        cookie: &str,
    ) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>
    {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut request = format!(
            "{}/ws/metrics",
            fixture.base.replacen("http://", "ws://", 1)
        )
        .into_client_request()
        .unwrap();
        request
            .headers_mut()
            .insert(header::COOKIE, cookie.parse().unwrap());
        tokio_tungstenite::connect_async(request).await.unwrap().0
    }

    #[cfg(winmng_feature = "dashboard")]
    async fn wait_for_ws_close(
        socket: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::Message;
        tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(Ok(message)) = socket.next().await {
                if matches!(message, Message::Close(_)) {
                    break;
                }
            }
        })
        .await
        .expect("revoked WebSocket remained usable");
    }

    #[cfg(winmng_feature = "dashboard")]
    #[tokio::test]
    async fn logout_closes_an_existing_privileged_websocket_and_rejects_reuse() {
        use futures_util::StreamExt;
        let fixture = ManagerFixture::new(true).await;
        let login = fixture.post("password=password").await;
        let cookie = login.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let mut socket = metrics_ws(&fixture, &cookie).await;
        assert!(
            tokio::time::timeout(Duration::from_secs(3), socket.next())
                .await
                .unwrap()
                .unwrap()
                .is_ok()
        );
        let logout = fixture
            .client
            .get(format!("{}/logout", fixture.base))
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(logout.status(), StatusCode::SEE_OTHER);
        wait_for_ws_close(&mut socket).await;
        let reuse = fixture
            .client
            .get(format!("{}/api/unknown", fixture.base))
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(reuse.status(), StatusCode::UNAUTHORIZED);
    }

    #[cfg(winmng_feature = "dashboard")]
    #[tokio::test]
    async fn evicting_the_oldest_session_also_closes_its_websocket() {
        let fixture = ManagerFixture::new(true).await;
        let login = fixture.post("password=password").await;
        let cookie = login.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let token = cookie.strip_prefix("winmng_session=").unwrap();
        let mut socket = metrics_ws(&fixture, &cookie).await;
        {
            let mut sessions = fixture.state.auth.sessions.lock().unwrap();
            for index in 1..SESSION_CAP {
                sessions.insert(
                    format!("newer-session-{index}"),
                    Session {
                        created: Instant::now(),
                        alive: tokio::sync::watch::channel(()).0,
                    },
                );
            }
        }
        let response = create_session(&fixture.state, false).unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            fixture.state.auth.sessions.lock().unwrap().len(),
            SESSION_CAP
        );
        assert!(
            !fixture
                .state
                .auth
                .sessions
                .lock()
                .unwrap()
                .contains_key(token)
        );
        wait_for_ws_close(&mut socket).await;
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, cookie.parse().unwrap());
        assert!(!fixture.state.auth.valid(&headers));
    }

    #[cfg(winmng_feature = "dashboard")]
    #[tokio::test]
    async fn absolute_session_expiry_closes_websocket_without_another_http_request() {
        let fixture = ManagerFixture::new(true).await;
        let login = fixture.post("password=password").await;
        let cookie = login.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let token = cookie.strip_prefix("winmng_session=").unwrap();
        fixture
            .state
            .auth
            .sessions
            .lock()
            .unwrap()
            .get_mut(token)
            .unwrap()
            .created = Instant::now() - TTL + Duration::from_millis(200);
        let mut socket = metrics_ws(&fixture, &cookie).await;
        wait_for_ws_close(&mut socket).await;
        let reuse = fixture
            .client
            .get(format!("{}/api/unknown", fixture.base))
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(reuse.status(), StatusCode::UNAUTHORIZED);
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
