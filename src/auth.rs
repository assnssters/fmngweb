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
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

const TTL: Duration = Duration::from_secs(12 * 60 * 60);
const SESSION_CAP: usize = 1024;
const COOKIE: &str = "winmng_session";

pub struct AuthState {
    hash: String,
    sessions: Mutex<HashMap<String, Instant>>,
    attempts: Mutex<HashMap<IpAddr, (Instant, u32)>>,
    crypto: Arc<tokio::sync::Semaphore>,
}
impl AuthState {
    pub fn new(root: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let path = root.join("pass.hash");
        let hash = std::fs::read_to_string(path)
            .map_err(|e| {
                std::io::Error::new(
                    e.kind(),
                    format!("{e}; configure a password with winmng --setpass PASSWORD"),
                )
            })?
            .trim()
            .to_string();
        if !hash.starts_with("scrypt:") && !hash.starts_with("pbkdf2:sha256:") {
            return Err("Unsupported password format. Use --setpass to configure it.".into());
        }
        Ok(Self {
            hash,
            sessions: Mutex::new(HashMap::new()),
            attempts: Mutex::new(HashMap::new()),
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
        let mut attempts = self.attempts.lock().unwrap();
        let now = Instant::now();
        attempts.retain(|_, (t, _)| now.duration_since(*t) < Duration::from_secs(60));
        if attempts.len() >= 4096 && !attempts.contains_key(&ip) {
            return false;
        }
        let item = attempts.entry(ip).or_insert((now, 0));
        item.1 += 1;
        item.1 <= 10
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
    headers.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    headers.insert("referrer-policy", "same-origin".parse().unwrap());
    response
}

pub async fn login_page(
    State(s): State<AppState>,
) -> Result<axum::response::Html<String>, ApiError> {
    crate::render(
        &s,
        "login.html",
        minijinja::context! {messages=>Vec::<String>::new()},
    )
}
#[derive(Deserialize)]
pub struct LoginForm {
    password: String,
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
    let permit = s.auth.crypto.clone().try_acquire_owned().map_err(|_| {
        ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "Login busy; retry shortly".into(),
        )
    })?;
    let hash = s.auth.hash.clone();
    let valid = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        verify(&hash, &form.password)
    })
    .await
    .unwrap_or(false);
    if !valid {
        return crate::render(
            &s,
            "login.html",
            minijinja::context! {messages=>vec!["Mật khẩu không đúng!"]},
        )
        .map(IntoResponse::into_response);
    }
    s.auth.attempts.lock().unwrap().remove(&ip);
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
            "{COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}",
            TTL.as_secs()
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
        format!("{COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0")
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
    if password.chars().count() < 3 || password.len() > 4096 {
        return Err("Password must contain 3–4096 characters".into());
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

#[cfg(test)]
mod tests {
    use super::*;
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
            hash: String::new(),
            sessions: Mutex::new(HashMap::new()),
            attempts: Mutex::new(HashMap::new()),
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
    fn websocket_and_post_origin_validation() {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "localhost:8080".parse().unwrap());
        h.insert(header::ORIGIN, "http://localhost:8080".parse().unwrap());
        assert!(same_origin(&h));
        h.insert(header::ORIGIN, "https://evil.example".parse().unwrap());
        assert!(!same_origin(&h));
    }
}
