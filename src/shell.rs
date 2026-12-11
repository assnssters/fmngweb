//! Native persistent terminals. No Python interpreter or per-WebSocket shell process.
use crate::{ApiError, AppState};
use axum::{
    Json, Router,
    extract::{
        Path as AxumPath, Query, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use futures_util::{SinkExt, StreamExt};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    sync::{broadcast, watch},
};

const SCROLLBACK_BYTES: usize = 80_000;
const MAX_SESSIONS: usize = 32;
const MAX_INPUT_BYTES: usize = 64 * 1024;
const COMMAND_OUTPUT_BYTES: usize = 512 * 1024;
const OUTPUT_WINDOW_BYTES: usize = 64 * 1024;
const OUTPUT_QUEUE_WINDOW: usize = 16;
const OUTPUT_ACK_HELLO: &[u8] = b"WMS1";
static EXEC_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);

fn error(status: StatusCode, message: impl ToString) -> ApiError {
    ApiError(status, message.to_string())
}
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Default)]
struct Output {
    history: String,
    polling: String,
}
fn append_bounded(buffer: &mut String, data: &str, capacity: usize) {
    buffer.push_str(data);
    if buffer.len() > capacity {
        let mut start = buffer.len() - capacity;
        while !buffer.is_char_boundary(start) {
            start += 1;
        }
        buffer.drain(..start);
    }
}

/// Decodes a PTY's byte stream without damaging UTF-8 characters split across reads.
#[derive(Default)]
struct Utf8Decoder {
    pending: Vec<u8>,
}
impl Utf8Decoder {
    fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut output = String::new();
        let mut offset = 0;
        while offset < self.pending.len() {
            match std::str::from_utf8(&self.pending[offset..]) {
                Ok(text) => {
                    output.push_str(text);
                    offset = self.pending.len();
                }
                Err(err) => {
                    let end = offset + err.valid_up_to();
                    // valid_up_to is guaranteed to terminate at a UTF-8 boundary.
                    output.push_str(std::str::from_utf8(&self.pending[offset..end]).unwrap_or(""));
                    offset = end;
                    match err.error_len() {
                        Some(len) => {
                            output.push('\u{fffd}');
                            offset += len;
                        }
                        None => break,
                    }
                }
            }
        }
        self.pending.drain(..offset);
        output
    }
    fn finish(&mut self) -> String {
        let result = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        result
    }
}

struct Session {
    id: String,
    kind: String,
    name: String,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    alive: AtomicBool,
    child_exited: AtomicBool,
    polling: bool,
    output: Mutex<Output>,
    output_progress: Condvar,
    updates: broadcast::Sender<Arc<str>>,
    exited: watch::Sender<bool>,
    #[cfg(unix)]
    pid: Option<u32>,
    #[cfg(windows)]
    job: windows_job::Job,
}
impl Session {
    fn descriptor(&self) -> Value {
        json!({"id": self.id, "type": self.kind, "name": self.name})
    }
    fn push_output(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        let mut output = lock(&self.output);
        append_bounded(&mut output.history, text, SCROLLBACK_BYTES);
        if self.polling {
            append_bounded(&mut output.polling, text, SCROLLBACK_BYTES);
        }
        // Subscribers are registered under the same mutex as replay generation.
        let _ = self.updates.send(Arc::from(text));
    }
    fn wait_for_output_capacity(&self) {
        let started = Instant::now();
        let mut output = lock(&self.output);
        // Pause the PTY reader instead of letting a fast command repeatedly
        // overrun the broadcast ring and reconnect a slow terminal renderer.
        // A dead subscriber cannot stall the persistent session indefinitely.
        while self.alive.load(Ordering::Acquire)
            && self.updates.len() >= OUTPUT_QUEUE_WINDOW
            && started.elapsed() < Duration::from_secs(5)
        {
            let result = self
                .output_progress
                .wait_timeout(output, Duration::from_millis(250))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            output = result.0;
        }
    }
    fn close(&self) {
        if self.alive.swap(false, Ordering::AcqRel) {
            #[cfg(windows)]
            self.job.terminate();
            #[cfg(unix)]
            if let Some(pid) = self.pid {
                // The PTY child is a session/process-group leader. Terminate commands
                // running inside it as well, so closing a tab cannot leave zombies.
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
            }
            if !self.child_exited.load(Ordering::Acquire) {
                let _ = lock(&self.killer).kill();
            }
        }
        let _ = self.exited.send(true);
        self.output_progress.notify_all();
    }
    fn input(&self, bytes: &[u8]) -> Result<(), ApiError> {
        if !self.alive.load(Ordering::Acquire) {
            return Err(error(StatusCode::GONE, "Shell session has exited"));
        }
        if bytes.len() > MAX_INPUT_BYTES {
            return Err(error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Terminal input exceeds 64 KiB",
            ));
        }
        let mut writer = lock(&self.writer);
        writer.write_all(bytes)?;
        writer.flush()?;
        Ok(())
    }
    fn resize(&self, text: &str) -> Result<(), ApiError> {
        let (cols, rows) = text
            .split_once(';')
            .ok_or_else(|| error(StatusCode::BAD_REQUEST, "Invalid terminal size"))?;
        let cols = cols.parse::<u16>().ok().filter(|v| (1..=1000).contains(v));
        let rows = rows.parse::<u16>().ok().filter(|v| (1..=1000).contains(v));
        let (cols, rows) = cols.zip(rows).ok_or_else(|| {
            error(
                StatusCode::BAD_REQUEST,
                "Terminal size must be between 1 and 1000",
            )
        })?;
        lock(&self.master)
            .resize(PtySize {
                cols,
                rows,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e))
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}

pub struct ShellState {
    root: PathBuf,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
}
impl ShellState {
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            sessions: Mutex::new(HashMap::new()),
        }
    }
    fn create(&self, id: String, kind: String, polling: bool) -> Result<Arc<Session>, ApiError> {
        let mut sessions = lock(&self.sessions);
        sessions.retain(|_, session| session.alive.load(Ordering::Acquire));
        if let Some(old) = sessions.remove(&id) {
            old.close();
        }
        if sessions.len() >= MAX_SESSIONS {
            return Err(error(
                StatusCode::TOO_MANY_REQUESTS,
                "Maximum of 32 terminal sessions reached",
            ));
        }
        let pty = native_pty_system()
            .openpty(PtySize::default())
            .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let mut command = CommandBuilder::new(default_shell());
        #[cfg(not(windows))]
        command.arg("-i");
        command.cwd(&self.root);
        command.env("TERM", "xterm-256color");
        let mut child = pty
            .slave
            .spawn_command(command)
            .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        #[cfg(windows)]
        let job = match windows_job::Job::assign(
            child
                .as_raw_handle()
                .expect("native Windows process handle"),
        ) {
            Ok(job) => job,
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err.into());
            }
        };
        let mut reader = pty
            .master
            .try_clone_reader()
            .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let writer = pty
            .master
            .take_writer()
            .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let killer = child.clone_killer();
        #[cfg(unix)]
        let pid = child.process_id();
        drop(pty.slave);
        let (updates, _) = broadcast::channel(32);
        let (exited, _) = watch::channel(false);
        let short = id.chars().take(4).collect::<String>();
        let label = if cfg!(windows) { "CMD" } else { "Shell" };
        let session = Arc::new(Session {
            name: format!(
                "{label}{} [{short}]",
                if kind == "admin" { " (Admin)" } else { "" }
            ),
            id: id.clone(),
            kind,
            master: Mutex::new(pty.master),
            writer: Mutex::new(writer),
            killer: Mutex::new(killer),
            alive: AtomicBool::new(true),
            child_exited: AtomicBool::new(false),
            polling,
            output: Mutex::new(Output::default()),
            output_progress: Condvar::new(),
            updates,
            exited,
            #[cfg(unix)]
            pid,
            #[cfg(windows)]
            job,
        });
        let weak = Arc::downgrade(&session);
        std::thread::Builder::new()
            .name("terminal-output".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let mut decoder = Utf8Decoder::default();
                let mut buffer = [0; 4096];
                loop {
                    if let Some(session) = weak.upgrade() {
                        session.wait_for_output_capacity();
                    } else {
                        break;
                    }
                    match reader.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(count) => {
                            let Some(session) = weak.upgrade() else {
                                break;
                            };
                            session.push_output(&decoder.push(&buffer[..count]));
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                if let Some(session) = weak.upgrade() {
                    session.push_output(&decoder.finish());
                    session.close();
                }
            })?;
        let weak = Arc::downgrade(&session);
        std::thread::Builder::new()
            .name("terminal-wait".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                let _ = child.wait();
                if let Some(session) = weak.upgrade() {
                    #[cfg(windows)]
                    session.job.terminate();
                    #[cfg(unix)]
                    if let Some(pid) = session.pid {
                        // A background command can keep the terminal's slave end
                        // open after the shell exits. Terminate that group so the
                        // reader reaches EOF and the session is removed promptly.
                        unsafe {
                            libc::kill(-(pid as i32), libc::SIGKILL);
                        }
                    }
                    // The reader drains the final PTY bytes before announcing exit.
                    session.child_exited.store(true, Ordering::Release);
                }
            })?;
        sessions.insert(id, session.clone());
        Ok(session)
    }
    fn find(&self, id: &str) -> Result<Arc<Session>, ApiError> {
        lock(&self.sessions)
            .get(id)
            .cloned()
            .ok_or_else(|| error(StatusCode::NOT_FOUND, "Shell session not found"))
    }
    fn remove(&self, id: &str) -> bool {
        if let Some(session) = lock(&self.sessions).remove(id) {
            session.close();
            true
        } else {
            false
        }
    }
    pub fn shutdown(&self) {
        for (_, session) in lock(&self.sessions).drain() {
            session.close();
        }
    }
}
impl Drop for ShellState {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn default_shell() -> std::ffi::OsString {
    #[cfg(windows)]
    {
        std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into())
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("SHELL")
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "sh".into())
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/shell/sessions",
            get(list_sessions).post(create_session),
        )
        .route(
            "/api/shell/sessions/{sid}",
            axum::routing::delete(delete_session),
        )
        .route("/api/shell/exec", post(shell_exec))
        .route("/api/shell/init", post(legacy_init))
        .route("/api/shell/write", post(legacy_write))
        .route("/api/shell/read", get(legacy_read))
        .route("/api/shell/close", post(legacy_close))
        .route("/ws/shell", get(ws_shell))
}
async fn list_sessions(State(state): State<AppState>) -> Json<Value> {
    let mut sessions = lock(&state.shell.sessions);
    sessions.retain(|_, session| session.alive.load(Ordering::Acquire));
    let mut result = sessions
        .values()
        .filter(|s| !s.polling)
        .map(|s| s.descriptor())
        .collect::<Vec<_>>();
    result.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    Json(json!(result))
}
#[derive(Deserialize)]
struct CreateRequest {
    #[serde(default, rename = "type")]
    kind: String,
}
async fn create_session(
    State(state): State<AppState>,
    Json(data): Json<CreateRequest>,
) -> Result<Json<Value>, ApiError> {
    let kind = if data.kind == "admin" {
        "admin"
    } else {
        "user"
    }
    .to_string();
    let session = tokio::task::spawn_blocking(move || {
        state
            .shell
            .create(crate::random_id()[..12].to_owned(), kind, false)
    })
    .await
    .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e))??;
    Ok(Json(session.descriptor()))
}
async fn delete_session(
    State(state): State<AppState>,
    AxumPath(sid): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let found = tokio::task::spawn_blocking(move || state.shell.remove(&sid))
        .await
        .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if !found {
        return Err(error(StatusCode::NOT_FOUND, "Shell session not found"));
    }
    Ok(Json(json!({"status":"ok"})))
}
#[derive(Deserialize)]
struct ShellQuery {
    #[serde(default)]
    sid: String,
    #[serde(default)]
    output_ack: bool,
}
async fn ws_shell(
    State(state): State<AppState>,
    Query(query): Query<ShellQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let session = state.shell.find(&query.sid)?;
    if !session.alive.load(Ordering::Acquire) {
        return Err(error(StatusCode::GONE, "Shell session has exited"));
    }
    Ok(ws
        .write_buffer_size(0)
        .max_write_buffer_size(128 * 1024)
        .max_message_size(MAX_INPUT_BYTES)
        .max_frame_size(MAX_INPUT_BYTES)
        .on_upgrade(move |ws| attach(ws, session, query.output_ack)))
}
async fn send_before_deadline<S>(sender: &mut S, message: Message, timeout: Duration) -> bool
where
    S: futures_util::Sink<Message> + Unpin,
{
    matches!(
        tokio::time::timeout(timeout, sender.send(message)).await,
        Ok(Ok(()))
    )
}
async fn terminal_send<S>(sender: &mut S, message: Message) -> bool
where
    S: futures_util::Sink<Message> + Unpin,
{
    send_before_deadline(sender, message, Duration::from_secs(5)).await
}
async fn attach(socket: WebSocket, session: Arc<Session>, output_ack: bool) {
    let (mut sender, mut receiver) = socket.split();
    let (mut updates, replay) = {
        let output = lock(&session.output);
        (session.updates.subscribe(), output.history.clone())
    };
    let mut exited = session.exited.subscribe();
    if output_ack
        && !terminal_send(
            &mut sender,
            Message::Binary(OUTPUT_ACK_HELLO.to_vec().into()),
        )
        .await
    {
        return;
    }
    let mut pending_output = if output_ack { replay.len() } else { 0 };
    let mut pending_since = Instant::now();
    if !replay.is_empty() && !terminal_send(&mut sender, Message::Text(replay.into())).await {
        return;
    }
    let mut session_exited = *exited.borrow();
    loop {
        if session_exited && updates.is_empty() && pending_output == 0 {
            break;
        }
        tokio::select! {
            changed = exited.changed(), if !session_exited => {
                if changed.is_err() || *exited.borrow() {
                    // Drain final output through the same parser window before
                    // closing; a process exit must not bypass flow control.
                    session_exited = true;
                }
            }
            update = updates.recv(), if !output_ack || pending_output < OUTPUT_WINDOW_BYTES => match update {
                Ok(text) => {
                    session.output_progress.notify_all();
                    if output_ack {
                        if pending_output == 0 { pending_since = Instant::now(); }
                        pending_output += text.len();
                    }
                    if !terminal_send(&mut sender, Message::Text(text.to_string().into())).await { break; }
                },
                // A slow client must reconnect and receive the bounded replay;
                // silently losing terminal output would corrupt xterm state.
                Err(_) => break,
            },
            _ = tokio::time::sleep_until((pending_since + Duration::from_secs(10)).into()), if output_ack && pending_output > 0 => break,
            message = receiver.next() => {
                let bytes = match message {
                    Some(Ok(Message::Text(text))) => {
                        if output_ack && let Some(bytes) = output_ack_message(&text) {
                            if bytes == 0 || bytes > pending_output { break; }
                            pending_output -= bytes;
                            pending_since = Instant::now();
                            continue;
                        }
                        if let Some(size) = resize_message(&text) {
                            let session = session.clone();
                            let size = size.to_owned();
                            if tokio::task::spawn_blocking(move || session.resize(&size)).await.is_err() { break; }
                            continue;
                        }
                        text.as_bytes().to_vec()
                    }
                    Some(Ok(Message::Binary(bytes))) => bytes.to_vec(),
                    Some(Ok(Message::Ping(data))) => {
                        if !terminal_send(&mut sender, Message::Pong(data)).await { break; }
                        continue;
                    }
                    Some(Ok(Message::Pong(_))) => continue,
                    _ => break,
                };
                let session = session.clone();
                if !matches!(tokio::task::spawn_blocking(move || session.input(&bytes)).await, Ok(Ok(()))) { break; }
            }
        }
    }
    drop(updates);
    session.output_progress.notify_all();
    terminal_send(&mut sender, Message::Close(None)).await;
}

fn output_ack_message(text: &str) -> Option<usize> {
    let bytes = text.strip_prefix("\u{2}ack:")?;
    if bytes.is_empty() || !bytes.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    bytes.parse().ok()
}

fn resize_message(text: &str) -> Option<&str> {
    let size = text.strip_prefix('\x01')?;
    let (cols, rows) = size.split_once(';')?;
    if !cols.is_empty()
        && !rows.is_empty()
        && cols.bytes().all(|byte| byte.is_ascii_digit())
        && rows.bytes().all(|byte| byte.is_ascii_digit())
    {
        Some(size)
    } else {
        // Ctrl+A is ordinary shell input unless followed by a resize payload.
        None
    }
}

#[derive(Deserialize)]
struct LegacyRequest {
    #[serde(default)]
    tab_id: String,
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    input: String,
}
async fn legacy_init(
    State(state): State<AppState>,
    Json(data): Json<LegacyRequest>,
) -> Result<Json<Value>, ApiError> {
    if data.tab_id.is_empty() || data.tab_id.len() > 128 {
        return Err(error(StatusCode::BAD_REQUEST, "Invalid tab_id"));
    }
    let kind = if data.kind == "admin" {
        "admin"
    } else {
        "user"
    }
    .to_string();
    tokio::task::spawn_blocking(move || {
        state
            .shell
            .create(format!("legacy:{}", data.tab_id), kind, true)
    })
    .await
    .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e))??;
    Ok(Json(json!({"status":"ok"})))
}
async fn legacy_write(
    State(state): State<AppState>,
    Json(data): Json<LegacyRequest>,
) -> Result<Json<Value>, ApiError> {
    let session = state.shell.find(&format!("legacy:{}", data.tab_id))?;
    tokio::task::spawn_blocking(move || session.input(data.input.as_bytes()))
        .await
        .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e))??;
    Ok(Json(json!({"status":"ok"})))
}
#[derive(Deserialize)]
struct LegacyQuery {
    #[serde(default)]
    tab_id: String,
}
async fn legacy_read(
    State(state): State<AppState>,
    Query(query): Query<LegacyQuery>,
) -> Json<Value> {
    let output = match state.shell.find(&format!("legacy:{}", query.tab_id)) {
        Ok(session) => std::mem::take(&mut lock(&session.output).polling),
        Err(_) => String::new(),
    };
    Json(json!({"output": output}))
}
async fn legacy_close(
    State(state): State<AppState>,
    Json(data): Json<LegacyRequest>,
) -> Result<Json<Value>, ApiError> {
    tokio::task::spawn_blocking(move || state.shell.remove(&format!("legacy:{}", data.tab_id)))
        .await
        .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({"status":"ok"})))
}

#[derive(Deserialize)]
struct ExecRequest {
    #[serde(default)]
    cmd: String,
    cwd: Option<String>,
}
async fn shell_exec(State(state): State<AppState>, Json(data): Json<ExecRequest>) -> Json<Value> {
    let cwd = data
        .cwd
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or(state.root);
    match execute_command(&data.cmd, &cwd, Duration::from_secs(30)).await {
        Ok(output) => Json(output),
        Err(err) => Json(json!({"stdout":"", "stderr":err.1, "returncode":-1})),
    }
}

async fn read_capped(
    mut reader: impl AsyncRead + Unpin,
    storage: Arc<Mutex<Vec<u8>>>,
) -> std::io::Result<()> {
    let mut buffer = [0; 8192];
    loop {
        let count = reader.read(&mut buffer).await?;
        if count == 0 {
            return Ok(());
        }
        let mut data = lock(&storage);
        let keep = (COMMAND_OUTPUT_BYTES - data.len()).min(count);
        data.extend_from_slice(&buffer[..keep]);
    }
}

/// Runs one command with bounded output and a deadline, shared by module actions.
pub async fn execute_command(
    command: &str,
    cwd: &Path,
    timeout: Duration,
) -> Result<Value, ApiError> {
    let _slot = EXEC_SLOTS.try_acquire().map_err(|_| {
        error(
            StatusCode::TOO_MANY_REQUESTS,
            "At most 8 commands can run concurrently",
        )
    })?;
    if command.trim().is_empty() {
        return Err(error(StatusCode::BAD_REQUEST, "No command"));
    }
    if command.len() > MAX_INPUT_BYTES {
        return Err(error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Command exceeds 64 KiB",
        ));
    }
    let mut process = tokio::process::Command::new(default_shell());
    #[cfg(windows)]
    {
        process
            .args(["/D", "/S", "/C", command])
            .creation_flags(0x08000000);
    }
    #[cfg(not(windows))]
    {
        process.args(["-c", command]).process_group(0);
    }
    process
        .current_dir(cwd)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = process.spawn()?;
    #[cfg(windows)]
    let _job = {
        match windows_job::Job::assign(child.raw_handle().expect("newly spawned Windows process")) {
            Ok(job) => job,
            Err(err) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err(err.into());
            }
        }
    };
    let pid = child.id();
    let stdout = Arc::new(Mutex::new(Vec::new()));
    let stderr = Arc::new(Mutex::new(Vec::new()));
    let mut output_reader = tokio::spawn(read_capped(
        child.stdout.take().expect("piped stdout"),
        stdout.clone(),
    ));
    let mut error_reader = tokio::spawn(read_capped(
        child.stderr.take().expect("piped stderr"),
        stderr.clone(),
    ));
    let status = tokio::time::timeout(timeout, child.wait()).await;
    let (returncode, timed_out) = match status {
        Ok(status) => (status?.code().unwrap_or(-1), false),
        Err(_) => {
            #[cfg(windows)]
            _job.terminate();
            #[cfg(unix)]
            if let Some(pid) = pid {
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
            (-1, true)
        }
    };
    // Background descendants may inherit stdout/stderr. Do not wait forever for
    // those pipes once the requested command itself has completed.
    if tokio::time::timeout(Duration::from_secs(1), async {
        let _ = (&mut output_reader).await;
        let _ = (&mut error_reader).await;
    })
    .await
    .is_err()
    {
        #[cfg(windows)]
        _job.terminate();
        #[cfg(unix)]
        if let Some(pid) = pid {
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
        output_reader.abort();
        error_reader.abort();
    }
    let stdout = lock(&stdout);
    let stderr = lock(&stderr);
    let mut stderr_text = String::from_utf8_lossy(&stderr).into_owned();
    if timed_out {
        stderr_text.push_str(&format!("\nCommand timed out ({}s)", timeout.as_secs_f32()));
    }
    Ok(json!({
        "stdout":String::from_utf8_lossy(&stdout), "stderr":stderr_text, "returncode":returncode,
        "truncated":stdout.len() == COMMAND_OUTPUT_BYTES || stderr.len() == COMMAND_OUTPUT_BYTES,
        "timed_out":timed_out,
    }))
}

/// A native job contains every descendant of a terminal/command. Closing it
/// terminates remaining processes, including children holding output pipes.
#[cfg(windows)]
mod windows_job {
    use std::{ffi::c_void, io, ptr};
    type Handle = *mut c_void;
    #[repr(C)]
    struct BasicLimits {
        per_process_time: i64,
        per_job_time: i64,
        flags: u32,
        minimum_working_set: usize,
        maximum_working_set: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }
    #[repr(C)]
    struct IoCounters {
        read_operations: u64,
        write_operations: u64,
        other_operations: u64,
        read_bytes: u64,
        write_bytes: u64,
        other_bytes: u64,
    }
    #[repr(C)]
    struct ExtendedLimits {
        basic: BasicLimits,
        io: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory: usize,
        peak_job_memory: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(
            job: Handle,
            class: u32,
            information: *const c_void,
            length: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        fn TerminateJobObject(job: Handle, exit_code: u32) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
    }
    pub struct Job(Handle);
    // The owned kernel handle is valid across threads; no borrowed buffers escape.
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}
    impl Job {
        pub fn assign(process: Handle) -> io::Result<Self> {
            let handle = unsafe { CreateJobObjectW(ptr::null_mut(), ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Self(handle);
            let mut limits: ExtendedLimits = unsafe { std::mem::zeroed() };
            limits.basic.flags = 0x0000_2000; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            if unsafe {
                SetInformationJobObject(
                    handle,
                    9,
                    (&limits as *const ExtendedLimits).cast(),
                    size_of::<ExtendedLimits>() as u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            if unsafe { AssignProcessToJobObject(handle, process) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }
        pub fn terminate(&self) {
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }
    }
    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn slow_websocket_sender_has_a_deadline() {
        struct Stalled;
        impl futures_util::Sink<Message> for Stalled {
            type Error = std::convert::Infallible;
            fn poll_ready(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
            ) -> std::task::Poll<Result<(), Self::Error>> {
                std::task::Poll::Pending
            }
            fn start_send(self: std::pin::Pin<&mut Self>, _: Message) -> Result<(), Self::Error> {
                unreachable!()
            }
            fn poll_flush(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
            ) -> std::task::Poll<Result<(), Self::Error>> {
                std::task::Poll::Pending
            }
            fn poll_close(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
            ) -> std::task::Poll<Result<(), Self::Error>> {
                std::task::Poll::Pending
            }
        }
        assert!(
            !send_before_deadline(
                &mut Stalled,
                Message::Text("Tiếng Việt".into()),
                Duration::from_millis(10)
            )
            .await
        );
    }
    #[test]
    fn bounded_history_preserves_unicode() {
        let mut history = String::new();
        append_bounded(
            &mut history,
            &"Tiếng Việt 🎉".repeat(20_000),
            SCROLLBACK_BYTES,
        );
        assert!(history.len() <= SCROLLBACK_BYTES);
        assert!(history.ends_with("Việt 🎉"));
    }
    #[test]
    fn utf8_decoder_handles_split_and_invalid_sequences() {
        let mut decoder = Utf8Decoder::default();
        assert_eq!(decoder.push(&[0xf0, 0x9f]), "");
        assert_eq!(decoder.push(&[0x8e, 0x89, b'!', 0xff]), "🎉!\u{fffd}");
        assert_eq!(decoder.push(&[0xc3]), "");
        assert_eq!(decoder.finish(), "\u{fffd}");
    }
    #[test]
    fn vietnamese_output_survives_every_utf8_read_boundary() {
        let text = "Tiếng Việt: Đường truyền ổn định — a\u{0306}\u{0301} 🎉\r\n";
        let bytes = text.as_bytes();
        for boundary in 0..=bytes.len() {
            let mut decoder = Utf8Decoder::default();
            let mut output = decoder.push(&bytes[..boundary]);
            output.push_str(&decoder.push(&bytes[boundary..]));
            output.push_str(&decoder.finish());
            assert_eq!(output, text, "UTF-8 split at byte {boundary}");
        }
        let mut decoder = Utf8Decoder::default();
        let mut output = String::new();
        for byte in bytes {
            output.push_str(&decoder.push(std::slice::from_ref(byte)));
        }
        output.push_str(&decoder.finish());
        assert_eq!(output, text);
    }
    #[test]
    fn ctrl_a_and_unicode_input_are_not_resize_messages() {
        assert_eq!(resize_message("\x0180;24"), Some("80;24"));
        assert_eq!(resize_message("\x01"), None);
        assert_eq!(resize_message("\x01Tiếng Việt"), None);
        assert_eq!(resize_message("\x0180;24\r"), None);
        assert_eq!(resize_message("\x01;24"), None);
    }
    #[tokio::test]
    async fn command_execution_and_timeout() {
        let cwd = std::env::current_dir().unwrap();
        let output = execute_command("echo native-command", &cwd, Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(output["returncode"], 0);
        assert!(
            output["stdout"]
                .as_str()
                .unwrap()
                .contains("native-command")
        );
        #[cfg(unix)]
        {
            let timed = execute_command("sleep 10", &cwd, Duration::from_millis(80))
                .await
                .unwrap();
            assert_eq!(timed["timed_out"], true);
            assert_eq!(timed["returncode"], -1);
            let output = execute_command("head -c 600000 /dev/zero", &cwd, Duration::from_secs(2))
                .await
                .unwrap();
            assert_eq!(
                output["stdout"].as_str().unwrap().len(),
                COMMAND_OUTPUT_BYTES
            );
            assert_eq!(output["truncated"], true);
        }
    }
    #[test]
    fn native_pty_lifecycle_resize_and_replay() {
        let state = ShellState::new(&std::env::current_dir().unwrap());
        let session = state
            .create("test-terminal".into(), "user".into(), true)
            .unwrap();
        session.resize("110;30").unwrap();
        assert_eq!(lock(&session.master).get_size().unwrap().cols, 110);
        assert!(session.resize("0;30").is_err());
        #[cfg(unix)]
        session
            .input(b"printf '\\156ative-pty-output\\n'\r")
            .unwrap();
        #[cfg(windows)]
        session.input(b"echo native-pty-output\r").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let history = lock(&session.output).history.clone();
            #[cfg(unix)]
            let executed = history.contains("native-pty-output");
            #[cfg(windows)]
            let executed = history.matches("native-pty-output").count() >= 2;
            if executed {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "PTY failed to echo output"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!lock(&session.output).polling.is_empty());
        assert!(state.remove("test-terminal"));
        assert!(!session.alive.load(Ordering::Acquire));
    }
    #[cfg(unix)]
    #[test]
    fn native_pty_preserves_vietnamese_input_and_output() {
        let state = ShellState::new(&std::env::current_dir().unwrap());
        let session = state
            .create("test-vietnamese-terminal".into(), "user".into(), true)
            .unwrap();
        // The emitted marker differs from the echoed command, so this checks
        // actual UTF-8 command execution and PTY output rather than line echo.
        session
            .input("printf '\\156ative: Tiếng Việt Đường truyền 🎉\\n'\r".as_bytes())
            .unwrap();
        let expected = "native: Tiếng Việt Đường truyền 🎉";
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            if lock(&session.output).history.contains(expected) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "PTY corrupted Vietnamese text"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(state.remove("test-vietnamese-terminal"));
    }
}
