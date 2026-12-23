//! Native persistent terminals. No Python interpreter or per-WebSocket shell process.
#[cfg(all(test, unix))]
use crate::common::process::COMMAND_OUTPUT_BYTES;
#[cfg(windows)]
use crate::common::process::default_shell;
use crate::common::process::execute_command;
#[cfg(windows)]
use crate::common::windows_job;
use crate::{ApiError, AppState};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{
        Path as AxumPath, Query, State, WebSocketUpgrade,
        ws::{Message, Utf8Bytes, WebSocket},
    },
    http::StatusCode,
    response::Response,
    routing::{get, post},
};
use futures_util::{SinkExt, StreamExt};
use portable_pty::{
    Child, ChildKiller, CommandBuilder, MasterPty, PtySize, SlavePty, native_pty_system,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    ffi::OsString,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast, mpsc, oneshot, watch};

const SCROLLBACK_BYTES: usize = 80_000;
const MAX_SESSIONS: usize = 32;
const MAX_INPUT_BYTES: usize = 64 * 1024;
const INPUT_QUEUE_SIZE: usize = 16;
// The acknowledged window bounds memory per viewer, not smoothness. A small
// window turns the round-trip time into the transfer rate (a 64 KiB window at
// 400 ms RTT is about 160 KiB/s), so a slow phone link replays and stalls
// constantly. 512 KiB keeps several frames in flight while still bounding a
// stalled renderer to one replay.
const OUTPUT_WINDOW_BYTES: usize = 512 * 1024;
const OUTPUT_QUEUE_WINDOW: usize = 16;
const OUTPUT_ACK_HELLO: &[u8] = b"WMS1";
const MAX_SHELL_CONNECTIONS: usize = 128;

#[derive(Default)]
struct TerminalControl {
    owner: Option<String>,
    // Join order determines who inherits resize/delete on disconnect.
    connections: Vec<String>,
    cols: u16,
    rows: u16,
}
impl TerminalControl {
    fn require_owner(&self, key: &str) -> Result<(), ApiError> {
        if self.owner.as_deref() == Some(key) {
            Ok(())
        } else {
            Err(error(
                StatusCode::CONFLICT,
                "Take control to resize or close this terminal",
            ))
        }
    }
}

/// Dropping an upgrade or connection always releases its slot and ownership.
struct TerminalConnection {
    session: Arc<Session>,
    key: String,
    _permit: OwnedSemaphorePermit,
}
impl Drop for TerminalConnection {
    fn drop(&mut self) {
        let mut control = lock(&self.session.control);
        control.connections.retain(|key| *key != self.key);
        if control.owner.as_deref() == Some(self.key.as_str()) {
            control.owner = control.connections.first().cloned();
        }
        self.session
            .control_changed
            .send_modify(|version| *version = version.wrapping_add(1));
        // Revocation cancels attach before its normal tail can wake the PTY.
        self.session.output_progress.notify_all();
    }
}

fn error(status: StatusCode, message: impl ToString) -> ApiError {
    ApiError(status, message.to_string())
}
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(unix)]
fn account_shell() -> Option<OsString> {
    use std::{ffi::CStr, os::unix::ffi::OsStrExt};

    // Services do not always inherit SHELL. Read the current account without
    // getpwuid's shared static storage, keeping even large NSS records bounded.
    let mut buffer = vec![0u8; 4096];
    loop {
        let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut found = std::ptr::null_mut();
        let status = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                entry.as_mut_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut found,
            )
        };
        if status == libc::ERANGE && buffer.len() < 64 * 1024 {
            buffer.resize(buffer.len() * 2, 0);
            continue;
        }
        if status != 0 || found.is_null() {
            return None;
        }
        // A successful lookup initializes entry and leaves its strings valid
        // inside buffer until the shell name has been copied below.
        let entry = unsafe { entry.assume_init() };
        if entry.pw_shell.is_null() {
            return None;
        }
        let shell = unsafe { CStr::from_ptr(entry.pw_shell) }.to_bytes();
        return (!shell.is_empty()).then(|| std::ffi::OsStr::from_bytes(shell).to_owned());
    }
}

#[cfg(not(windows))]
fn unix_shell_candidates(default: Option<OsString>) -> Vec<OsString> {
    let default = default.filter(|shell| !shell.is_empty());
    let plain_sh = default
        .as_ref()
        .is_some_and(|shell| Path::new(shell).file_name() == Some(std::ffi::OsStr::new("sh")));
    let mut candidates = Vec::with_capacity(4);
    if !plain_sh && let Some(shell) = default.as_ref() {
        candidates.push(shell.clone());
    }
    candidates.push("bash".into());
    if plain_sh && let Some(shell) = default {
        candidates.push(shell);
    }
    candidates.push("sh".into());
    let mut unique = Vec::with_capacity(candidates.len());
    for shell in candidates {
        if !unique.contains(&shell) {
            unique.push(shell);
        }
    }
    unique
}

fn terminal_shell_candidates() -> Vec<OsString> {
    #[cfg(windows)]
    {
        vec![default_shell()]
    }
    #[cfg(not(windows))]
    {
        let default = std::env::var_os("SHELL").filter(|shell| !shell.is_empty());
        #[cfg(unix)]
        let default = default.or_else(account_shell);
        unix_shell_candidates(default)
    }
}

#[cfg(any(windows, test))]
fn is_windows_cmd(shell: &std::ffi::OsStr) -> bool {
    let path = shell.to_string_lossy();
    let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
    name.eq_ignore_ascii_case("cmd.exe") || name.eq_ignore_ascii_case("cmd")
}

/// CMD treats even a verbatim local drive (`\\?\C:\...`) as an unsupported
/// UNC working directory and silently switches to C:\Windows. Only remove the
/// verbatim prefix when what remains is an absolute drive-letter path. Real
/// UNC (`\\server\share` / `\\?\UNC\server\share`) and device paths cannot be
/// represented as a CMD working directory; do not turn them into relative paths
/// or implicitly map network drives. UTF-16 slicing preserves Unicode exactly.
#[cfg(any(windows, test))]
fn windows_cmd_cwd(path: &[u16]) -> Result<&[u16], &'static str> {
    let path = path.strip_prefix(&[92, 92, 63, 92]).unwrap_or(path);
    if path.len() >= 3
        && ((65..=90).contains(&path[0]) || (97..=122).contains(&path[0]))
        && path[1] == 58
        && matches!(path[2], 47 | 92)
    {
        Ok(path)
    } else {
        Err(
            "CMD requires a local drive-letter terminal_home; UNC and device paths are not supported (use a COMSPEC shell supporting UNC)",
        )
    }
}

#[cfg(windows)]
fn windows_shell_directory(root: &Path, shell: &std::ffi::OsStr) -> Result<OsString, ApiError> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    if !is_windows_cmd(shell) {
        // A custom COMSPEC may support UNC or verbatim paths natively.
        return Ok(root.as_os_str().to_owned());
    }
    let wide: Vec<_> = root.as_os_str().encode_wide().collect();
    let native =
        windows_cmd_cwd(&wide).map_err(|message| error(StatusCode::BAD_REQUEST, message))?;
    let native = OsString::from_wide(native);
    if native != root.as_os_str() && std::fs::canonicalize(&native)? != std::fs::canonicalize(root)?
    {
        // Win32 normalization can change names with trailing spaces/dots. Do
        // not start CMD in a different directory just to avoid its UNC check.
        return Err(error(
            StatusCode::BAD_REQUEST,
            "terminal_home cannot be represented as a CMD-compatible drive path",
        ));
    }
    Ok(native)
}

#[cfg(any(windows, test))]
fn configure_windows_shell(command: &mut CommandBuilder, shell: &std::ffi::OsStr) {
    if is_windows_cmd(shell) {
        // ConPTY's transport is UTF-8, but CMD and child programs still inherit
        // the OEM code page for byte-oriented input/output and redirection.
        // Configure this console only; leave custom COMSPEC shells untouched.
        command.args(["/K", "chcp 65001 >nul"]);
    }
}

fn windows_pty_options() -> Option<Value> {
    #[cfg(windows)]
    {
        static OPTIONS: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
        Some(
            OPTIONS
                .get_or_init(|| {
                    // sysinfo reads CurrentBuildNumber without creating a
                    // process. xterm uses it to distinguish legacy ConPTY
                    // wrapping from builds that support terminal reflow.
                    let build = sysinfo::System::kernel_version()
                        .and_then(|version| version.parse::<u32>().ok());
                    json!({ "backend":"conpty", "buildNumber":build })
                })
                .clone(),
        )
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn spawn_terminal_shell(
    slave: &dyn SlavePty,
    root: &Path,
    candidates: Vec<OsString>,
) -> Result<Box<dyn Child + Send + Sync>, ApiError> {
    let mut failures = Vec::with_capacity(candidates.len());
    for shell in candidates {
        let mut command = CommandBuilder::new(&shell);
        #[cfg(windows)]
        let cwd = windows_shell_directory(root, &shell)?;
        #[cfg(not(windows))]
        let cwd = root;
        #[cfg(windows)]
        {
            configure_windows_shell(&mut command, &shell);
            if let Some(context) = crate::windows_installer::shell_context() {
                command.env("WINMNG_INSTALL_CONTEXT", context);
            }
        }
        #[cfg(not(windows))]
        {
            command.arg("-i");
            command.env("SHELL", &shell);
            // A Linux service can start without a locale. In that case Bash
            // readline otherwise treats UTF-8 bytes as meta-key sequences.
            #[cfg(target_os = "linux")]
            if ["LC_ALL", "LC_CTYPE", "LANG"]
                .iter()
                .all(|key| std::env::var_os(key).is_none_or(|value| value.is_empty()))
            {
                command.env("LC_CTYPE", "C.UTF-8");
            }
        }
        command.cwd(cwd);
        command.env("TERM", "xterm-256color");
        match slave.spawn_command(command) {
            Ok(child) => return Ok(child),
            Err(err) => failures.push(format!("{}: {err}", shell.to_string_lossy())),
        }
    }
    Err(error(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Cannot start terminal shell: {}", failures.join("; ")),
    ))
}

/// Linux's canonical tty line discipline needs IUTF8 enabled to erase one
/// UTF-8 character when the browser sends a replacement followed by DEL.
/// Without it, erasing a Vietnamese character removes only its final byte and
/// leaves an invalid sequence (for example `bá` becomes `b�`). `openpty` does
/// not initialize this flag, so configure the shared master before spawning
/// the shell; the child inherits the same tty settings on its slave.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn enable_utf8_erase(master: &dyn MasterPty) -> Result<(), ApiError> {
    let fd = master.as_raw_fd().ok_or_else(|| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "PTY has no file descriptor",
        )
    })?;
    let mut termios = unsafe { std::mem::MaybeUninit::<libc::termios>::zeroed().assume_init() };
    if unsafe { libc::tcgetattr(fd, &mut termios) } != 0 {
        return Err(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            std::io::Error::last_os_error(),
        ));
    }
    termios.c_iflag |= libc::IUTF8;
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &termios) } != 0 {
        return Err(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            std::io::Error::last_os_error(),
        ));
    }
    Ok(())
}

#[derive(Default)]
struct Output {
    history: String,
    polling: String,
    total_bytes: u64,
    sequence: u64,
    read_through: u64,
}
impl Output {
    fn replay(&self, from: Option<u64>) -> (u64, String) {
        let oldest = self.total_bytes - self.history.len() as u64;
        if let Some(offset) = from
            && (oldest..=self.total_bytes).contains(&offset)
            && let Some(text) = self.history.get((offset - oldest) as usize..)
        {
            return (offset, text.to_owned());
        }
        (oldest, self.history.clone())
    }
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

enum TerminalInput {
    Write(Bytes, Option<oneshot::Sender<std::io::Result<()>>>),
    Stop,
}

struct Session {
    id: String,
    kind: String,
    name: String,
    master: Mutex<Box<dyn MasterPty + Send>>,
    input_tx: mpsc::Sender<TerminalInput>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    alive: AtomicBool,
    child_exited: AtomicBool,
    polling: bool,
    output: Mutex<Output>,
    output_progress: Condvar,
    updates: broadcast::Sender<Utf8Bytes>,
    exited: watch::Sender<bool>,
    control: Mutex<TerminalControl>,
    control_changed: watch::Sender<u64>,
    #[cfg(unix)]
    pid: Option<u32>,
    #[cfg(windows)]
    job: windows_job::Job,
}
impl Session {
    fn connect(
        self: &Arc<Self>,
        permit: OwnedSemaphorePermit,
    ) -> Result<TerminalConnection, ApiError> {
        let mut control = lock(&self.control);
        if !self.alive.load(Ordering::Acquire) {
            return Err(error(StatusCode::GONE, "Shell session has exited"));
        }
        let key = crate::random_id();
        control.connections.push(key.clone());
        if control.owner.is_none() {
            control.owner = Some(key.clone());
        }
        self.control_changed
            .send_modify(|version| *version = version.wrapping_add(1));
        Ok(TerminalConnection {
            session: self.clone(),
            key,
            _permit: permit,
        })
    }
    fn control_packet(&self, key: &str, output_start: Option<u64>) -> Vec<u8> {
        let control = lock(&self.control);
        let controlled = control.owner.as_deref() == Some(key);
        let mut packet = b"WMC1".to_vec();
        packet.extend_from_slice(
            json!({
                "controlled":controlled, "available":control.owner.is_none(),
                "shared_input":true, "participants":control.connections.len(),
                "output_start":output_start,
                "windows_pty":windows_pty_options(),
                "cols":control.cols, "rows":control.rows,
                "controller_key":if controlled { Some(key) } else { None }
            })
            .to_string()
            .as_bytes(),
        );
        packet
    }
    fn change_control(&self, key: &str, take: bool) {
        let mut control = lock(&self.control);
        if !control.connections.iter().any(|connected| connected == key) {
            return;
        }
        if take {
            control.owner = Some(key.into());
        } else if control.owner.as_deref() == Some(key) {
            control.owner = None;
        }
        self.control_changed
            .send_modify(|version| *version = version.wrapping_add(1));
    }
    fn controlled_resize(&self, key: &str, size: &str) -> Result<(), ApiError> {
        let mut control = lock(&self.control);
        control.require_owner(key)?;
        self.resize(size)?;
        let size = lock(&self.master)
            .get_size()
            .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        control.cols = size.cols;
        control.rows = size.rows;
        self.control_changed
            .send_modify(|version| *version = version.wrapping_add(1));
        Ok(())
    }
    fn descriptor(&self) -> Value {
        json!({"id": self.id, "type": self.kind, "name": self.name})
    }
    fn push_output(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        let mut output = lock(&self.output);
        append_bounded(&mut output.history, text, SCROLLBACK_BYTES);
        output.total_bytes += text.len() as u64;
        output.sequence += 1;
        if self.polling {
            append_bounded(&mut output.polling, text, SCROLLBACK_BYTES);
        }
        // Subscribers are registered under the same mutex as replay generation.
        let _ = self.updates.send(text.into());
    }
    fn subscribe_output(
        &self,
        from: Option<u64>,
    ) -> (broadcast::Receiver<Utf8Bytes>, u64, (u64, String)) {
        // Taking the replay and joining the live stream are one operation,
        // including when a slow viewer has fallen out of the broadcast ring.
        let mut output = lock(&self.output);
        output.read_through = output.sequence;
        self.output_progress.notify_one();
        (
            self.updates.subscribe(),
            output.sequence,
            output.replay(from),
        )
    }
    fn wait_for_output_capacity(&self) {
        let started = Instant::now();
        let mut output = lock(&self.output);
        // Backpressure follows the fastest reader. The broadcast ring is
        // bounded separately, so a stalled peer cannot freeze a shared PTY.
        while self.alive.load(Ordering::Acquire)
            && output.sequence - output.read_through >= OUTPUT_QUEUE_WINDOW as u64
            && self.updates.receiver_count() > 0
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
        // Preserve exit even if the last socket is still upgrading.
        self.exited.send_replace(true);
        // Wake an idle writer. A full queue already wakes it to check exited.
        let _ = self.input_tx.try_send(TerminalInput::Stop);
        self.output_progress.notify_all();
    }
    async fn input(&self, bytes: impl AsRef<[u8]>) -> Result<(), ApiError> {
        if bytes.as_ref().len() > MAX_INPUT_BYTES {
            return Err(error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Terminal input exceeds 64 KiB",
            ));
        }
        // Polling clients expect HTTP success only after the write completes.
        let (done, result) = oneshot::channel();
        let closed = || error(StatusCode::GONE, "Shell session has exited");
        self.input_tx
            .send(TerminalInput::Write(
                Bytes::copy_from_slice(bytes.as_ref()),
                Some(done),
            ))
            .await
            .map_err(|_| closed())?;
        result.await.map_err(|_| closed())??;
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
    connections: Arc<Semaphore>,
}
impl ShellState {
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            sessions: Mutex::new(HashMap::new()),
            connections: Arc::new(Semaphore::new(MAX_SHELL_CONNECTIONS)),
        }
    }
    fn create(&self, id: String, kind: String, polling: bool) -> Result<Arc<Session>, ApiError> {
        let mut sessions = lock(&self.sessions);
        sessions.retain(|_, session| session.alive.load(Ordering::Acquire));
        if sessions.contains_key(&id) {
            return Err(error(StatusCode::CONFLICT, "Shell session already exists"));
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
        #[cfg(any(target_os = "linux", target_os = "android"))]
        enable_utf8_erase(&*pty.master)?;
        let mut child = spawn_terminal_shell(&*pty.slave, &self.root, terminal_shell_candidates())?;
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
        let mut writer = pty
            .master
            .take_writer()
            .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let killer = child.clone_killer();
        #[cfg(unix)]
        let pid = child.process_id();
        drop(pty.slave);
        // Enough slots that a viewer at one window of unacknowledged output
        // still reads live messages instead of lagging into a full replay.
        let (updates, _) = broadcast::channel(64);
        let (input_tx, mut input_rx) = mpsc::channel(INPUT_QUEUE_SIZE);
        let (exited, _) = watch::channel(false);
        let (control_changed, _) = watch::channel(0);
        let short = id.chars().take(4).collect::<String>();
        let label = if cfg!(windows) { "CMD" } else { "Shell" };
        let session = Arc::new(Session {
            name: format!("{label} [{short}]"),
            id: id.clone(),
            kind,
            master: Mutex::new(pty.master),
            input_tx,
            killer: Mutex::new(killer),
            alive: AtomicBool::new(true),
            child_exited: AtomicBool::new(false),
            polling,
            output: Mutex::new(Output::default()),
            output_progress: Condvar::new(),
            updates,
            exited,
            control: Mutex::new(TerminalControl {
                cols: 80,
                rows: 24,
                ..TerminalControl::default()
            }),
            control_changed,
            #[cfg(unix)]
            pid,
            #[cfg(windows)]
            job,
        });
        // A PTY write can block as long as the foreground program isn't reading.
        // One FIFO writer per PTY keeps messages intact and leaves both socket
        // I/O and the server's shared blocking pool available during a paste.
        let exited = session.exited.subscribe();
        std::thread::Builder::new()
            .name("terminal-input".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                while let Some(TerminalInput::Write(bytes, done)) = input_rx.blocking_recv() {
                    if *exited.borrow() {
                        break;
                    }
                    let result = writer.write_all(&bytes).and_then(|_| writer.flush());
                    let failed = result.is_err();
                    if let Some(done) = done {
                        let _ = done.send(result);
                    }
                    if failed {
                        break;
                    }
                }
            })?;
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
    fn remove_controlled(&self, id: &str, query: &DeleteQuery) -> Result<bool, ApiError> {
        let mut sessions = lock(&self.sessions);
        let session = sessions
            .get(id)
            .ok_or_else(|| error(StatusCode::NOT_FOUND, "Shell session not found"))?;
        let control = lock(&session.control);
        if !control.connections.is_empty() {
            control.require_owner(&query.controller_key)?;
        }
        // A join may have raced the last participant count in the browser.
        // A normal close should then leave only this view, keeping the PTY.
        if query.if_alone && control.connections.len() > 1 {
            return Ok(false);
        }
        // Hold ownership until close finishes, then remove the exact session.
        session.close();
        drop(control);
        sessions.remove(id);
        Ok(true)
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
    Query(query): Query<DeleteQuery>,
) -> Result<Json<Value>, ApiError> {
    let ended = tokio::task::spawn_blocking(move || state.shell.remove_controlled(&sid, &query))
        .await
        .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, e))??;
    Ok(Json(json!({"status":"ok", "ended":ended})))
}
#[derive(Default, Deserialize)]
struct DeleteQuery {
    #[serde(default)]
    controller_key: String,
    #[serde(default)]
    if_alone: bool,
}
#[derive(Deserialize)]
struct ShellQuery {
    #[serde(default)]
    sid: String,
    #[serde(default)]
    output_ack: bool,
    #[serde(default)]
    control: bool,
    output_from: Option<u64>,
}
async fn ws_shell(
    State(state): State<AppState>,
    axum::Extension(lease): axum::Extension<crate::auth::SessionLease>,
    Query(query): Query<ShellQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let session = state.shell.find(&query.sid)?;
    if session.polling {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "Polling terminals use the legacy polling endpoints",
        ));
    }
    let permit = state
        .shell
        .connections
        .clone()
        .try_acquire_owned()
        .map_err(|_| {
            error(
                StatusCode::TOO_MANY_REQUESTS,
                "Shell connection limit reached",
            )
        })?;
    let connection = session.connect(permit)?;
    Ok(ws
        .write_buffer_size(0)
        .max_write_buffer_size(128 * 1024)
        .max_message_size(MAX_INPUT_BYTES)
        .max_frame_size(MAX_INPUT_BYTES)
        .on_upgrade(move |ws| lease.run_until_revoked(attach(ws, connection, query))))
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
async fn attach(socket: WebSocket, connection: TerminalConnection, query: ShellQuery) {
    let output_ack = query.output_ack;
    let control_protocol = query.control;
    let session = connection.session.clone();
    let mut control_changed = session.control_changed.subscribe();
    let (mut sender, mut receiver) = socket.split();
    let (mut updates, mut sequence, (start, replay)) = session.subscribe_output(query.output_from);
    let mut exited = session.exited.subscribe();
    if control_protocol
        && !terminal_send(
            &mut sender,
            Message::Binary(session.control_packet(&connection.key, Some(start)).into()),
        )
        .await
    {
        return;
    }
    if output_ack
        && !terminal_send(
            &mut sender,
            Message::Binary(OUTPUT_ACK_HELLO.to_vec().into()),
        )
        .await
    {
        return;
    }
    let mut next_byte = start + replay.len() as u64;
    let mut replay_needed = false;
    let mut pending_output = if output_ack { replay.len() } else { 0 };
    let mut pending_since = Instant::now();
    if !replay.is_empty() && !terminal_send(&mut sender, Message::Text(replay.into())).await {
        return;
    }
    let mut session_exited = *exited.borrow();
    let mut waiting_input = None;
    loop {
        if replay_needed && pending_output == 0 {
            // A slow renderer may be the last connection to drain after the
            // child exits. Its session is no longer available for a reconnect.
            let (live, at, (offset, text)) = session.subscribe_output(Some(next_byte));
            updates = live;
            sequence = at;
            replay_needed = false;
            if offset != next_byte {
                if !control_protocol {
                    break;
                }
                let status = session.control_packet(&connection.key, Some(offset));
                if !terminal_send(&mut sender, Message::Binary(status.into())).await {
                    break;
                }
            }
            next_byte = offset + text.len() as u64;
            if output_ack {
                pending_output = text.len();
                pending_since = Instant::now();
            }
            if !text.is_empty() && !terminal_send(&mut sender, Message::Text(text.into())).await {
                break;
            }
            continue;
        }
        if session_exited && updates.is_empty() && pending_output == 0 {
            break;
        }
        tokio::select! {
            changed = control_changed.changed(), if control_protocol => {
                if changed.is_err() || !terminal_send(&mut sender, Message::Binary(session.control_packet(&connection.key, None).into())).await { break; }
            }
            changed = exited.changed(), if !session_exited => {
                if changed.is_err() || *exited.borrow() {
                    // Drain final output through the same parser window before
                    // closing; a process exit must not bypass flow control.
                    session_exited = true;
                    waiting_input = None;
                }
            }
            update = updates.recv(), if !replay_needed && pending_output < OUTPUT_WINDOW_BYTES => match update {
                Ok(text) => {
                    sequence += 1;
                    next_byte += text.len() as u64;
                    {
                        let mut output = lock(&session.output);
                        if sequence > output.read_through {
                            output.read_through = sequence;
                            session.output_progress.notify_one();
                        }
                    }
                    if output_ack {
                        if pending_output == 0 { pending_since = Instant::now(); }
                        pending_output += text.len();
                    }
                    if !terminal_send(&mut sender, Message::Text(text)).await { break; }
                },
                Err(broadcast::error::RecvError::Lagged(_)) => replay_needed = true,
                Err(broadcast::error::RecvError::Closed) => break,
            },
            _ = tokio::time::sleep_until((pending_since + Duration::from_secs(10)).into()), if output_ack && pending_output > 0 => break,
            // Keep at most one additional message per socket when the PTY
            // queue is saturated. Continue serving output and exit events.
            permit = session.input_tx.reserve(), if waiting_input.is_some() => {
                if let (Ok(permit), Some(input)) = (permit, waiting_input.take()) {
                    permit.send(input);
                }
            }
            message = receiver.next(), if waiting_input.is_none() => {
                let bytes = match message {
                    Some(Ok(Message::Text(text))) => {
                        if output_ack && let Some(bytes) = output_ack_message(&text) {
                            if bytes == 0 || bytes > pending_output { break; }
                            pending_output -= bytes;
                            pending_since = Instant::now();
                            continue;
                        }
                        if control_protocol && matches!(text.as_str(), "\u{2}control:take" | "\u{2}control:release") {
                            let session = session.clone();
                            let key = connection.key.clone();
                            let take = text.ends_with(":take");
                            if tokio::task::spawn_blocking(move || session.change_control(&key, take)).await.is_err() { break; }
                            continue;
                        }
                        if let Some(size) = resize_message(&text) {
                            let session = session.clone();
                            let size = size.to_owned();
                            let key = connection.key.clone();
                            if tokio::task::spawn_blocking(move || session.controlled_resize(&key, &size)).await.is_err() { break; }
                            continue;
                        }
                        text.into()
                    }
                    Some(Ok(Message::Binary(bytes))) => bytes,
                    Some(Ok(Message::Ping(data))) => {
                        if !terminal_send(&mut sender, Message::Pong(data)).await { break; }
                        continue;
                    }
                    Some(Ok(Message::Pong(_))) => continue,
                    _ => break,
                };
                if !session_exited && let Err(mpsc::error::TrySendError::Full(input)) =
                    session.input_tx.try_send(TerminalInput::Write(bytes, None)) {
                    waiting_input = Some(input);
                }
            }
        }
    }
    drop(updates);
    session.output_progress.notify_all();
    drop(connection);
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
    session.input(data.input).await?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manager_shell_upgrade_requires_a_revocable_session() {
        let source = include_str!("backend.rs");
        let handler = source
            .split_once("async fn ws_shell(")
            .unwrap()
            .1
            .split_once("async fn send_before_deadline")
            .unwrap()
            .0
            .split_whitespace()
            .collect::<String>();
        assert!(
            handler.contains("axum::Extension(lease):axum::Extension<crate::auth::SessionLease>")
        );
        assert!(handler.contains("lease.run_until_revoked(attach(ws,connection,query))"));
    }

    #[test]
    fn windows_terminal_children_receive_installer_context_before_spawn() {
        let setup = include_str!("backend.rs")
            .split_once("fn spawn_terminal_shell(")
            .unwrap()
            .1
            .split_once("match slave.spawn_command(command)")
            .unwrap()
            .0
            .split_whitespace()
            .collect::<String>();
        assert!(setup.contains("#[cfg(windows)]{configure_windows_shell(&mutcommand,&shell);"));
        assert!(setup.contains("ifletSome(context)=crate::windows_installer::shell_context(){command.env(\"WINMNG_INSTALL_CONTEXT\",context);}"));
    }

    #[test]
    fn windows_cmd_cwd_preserves_unicode_and_drive_path_characters() {
        for (path, expected) in [
            (
                r"\\?\C:\Tiếng Việt\Đường dẫn ' & ! %PATH% 🎉",
                r"C:\Tiếng Việt\Đường dẫn ' & ! %PATH% 🎉",
            ),
            (r"\\?\d:\", r"d:\"),
            (r"C:\Tiếng Việt", r"C:\Tiếng Việt"),
            ("D:/folder with spaces", "D:/folder with spaces"),
        ] {
            let wide: Vec<_> = path.encode_utf16().collect();
            assert_eq!(
                windows_cmd_cwd(&wide).unwrap(),
                expected.encode_utf16().collect::<Vec<_>>()
            );
        }
        // Windows permits unpaired UTF-16 surrogates in names. Conversion must
        // neither replace them nor round-trip through a lossy UTF-8 string.
        let mut wide: Vec<_> = r"\\?\C:\name-".encode_utf16().collect();
        wide.push(0xd800);
        assert_eq!(windows_cmd_cwd(&wide).unwrap(), &wide[4..]);
    }

    #[test]
    fn windows_cmd_cwd_rejects_true_unc_device_and_relative_paths() {
        for path in [
            r"\\server\share\Tiếng Việt",
            r"\\?\UNC\server\share\Tiếng Việt",
            r"\\?\unc\server\share",
            r"\\.\C:\folder",
            r"\\?\Volume{volume-id}\folder",
            r"\\?\C:relative",
            r"C:relative",
            r"\root-relative",
            "relative",
            "",
        ] {
            let wide: Vec<_> = path.encode_utf16().collect();
            assert!(windows_cmd_cwd(&wide).is_err(), "must reject {path:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_cmd_directory_is_the_same_native_directory_and_custom_shells_are_unchanged() {
        let root = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let cwd = windows_shell_directory(&root, std::ffi::OsStr::new("cmd.exe")).unwrap();
        assert!(!cwd.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(std::fs::canonicalize(cwd).unwrap(), root);
        let unc = Path::new(r"\\?\UNC\server\share\Tiếng Việt");
        assert_eq!(
            windows_shell_directory(unc, std::ffi::OsStr::new("pwsh.exe")).unwrap(),
            unc.as_os_str()
        );
        let error = windows_shell_directory(unc, std::ffi::OsStr::new("cmd.exe")).unwrap_err();
        assert_eq!(error.0, StatusCode::BAD_REQUEST);
        assert!(error.1.contains("UNC"));
    }

    #[test]
    fn windows_cmd_configures_console_utf8_without_changing_other_shells() {
        for shell in ["cmd.exe", "CMD.EXE", r"C:\Windows\System32\cmd.exe", "cmd"] {
            let mut command = CommandBuilder::new(shell);
            configure_windows_shell(&mut command, std::ffi::OsStr::new(shell));
            assert_eq!(
                command.get_argv(),
                &vec![
                    OsString::from(shell),
                    OsString::from("/K"),
                    OsString::from("chcp 65001 >nul")
                ]
            );
        }
        for shell in ["pwsh.exe", "powershell.exe", "bash.exe"] {
            let mut command = CommandBuilder::new(shell);
            configure_windows_shell(&mut command, std::ffi::OsStr::new(shell));
            assert_eq!(command.get_argv(), &vec![OsString::from(shell)]);
        }
    }

    // Shell startup (Bash sourcing rc files) is slow when the whole suite runs
    // in parallel, so PTY waits share one generous deadline instead of a fixed
    // short one. The assertions themselves are unchanged.
    #[cfg(unix)]
    const PTY_WAIT: Duration = Duration::from_secs(30);

    /// Polls the session's scrollback until `needle` appears. On timeout the
    /// panic message carries the captured history, so a failure shows whether
    /// the shell never started, the input was mangled, or output was delayed.
    #[cfg(unix)]
    async fn wait_for_history(session: &Session, needle: &str, context: &str) {
        let deadline = Instant::now() + PTY_WAIT;
        loop {
            let history = lock(&session.output).history.clone();
            if history.contains(needle) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{context}: {needle:?} not found after {PTY_WAIT:?}; history so far: {history:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn terminal_shell_candidates_prefer_bash_over_plain_sh() {
        assert_eq!(
            unix_shell_candidates(Some("/bin/sh".into())),
            vec![OsString::from("bash"), "/bin/sh".into(), "sh".into()]
        );
        assert_eq!(
            unix_shell_candidates(Some("/usr/bin/fish".into())),
            vec![OsString::from("/usr/bin/fish"), "bash".into(), "sh".into()]
        );
        for default in [
            None,
            Some(OsString::new()),
            Some("sh".into()),
            Some("bash".into()),
        ] {
            assert_eq!(
                unix_shell_candidates(default),
                vec![OsString::from("bash"), "sh".into()]
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn terminal_shell_spawn_falls_back_after_a_missing_default() {
        let pty = native_pty_system().openpty(PtySize::default()).unwrap();
        let root = std::env::current_dir().unwrap();
        let mut child = spawn_terminal_shell(
            &*pty.slave,
            &root,
            vec!["/winmng-test-missing-shell".into(), "sh".into()],
        )
        .unwrap();
        assert!(child.process_id().is_some());
        child.kill().unwrap();
        let _ = child.wait().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn terminal_shell_spawn_reports_all_failures() {
        let pty = native_pty_system().openpty(PtySize::default()).unwrap();
        let result = spawn_terminal_shell(
            &*pty.slave,
            &std::env::current_dir().unwrap(),
            vec![
                "/winmng-test-missing-default".into(),
                "/winmng-test-missing-fallback".into(),
            ],
        );
        let error = match result {
            Ok(_) => panic!("missing shells must fail"),
            Err(error) => error,
        };
        assert_eq!(error.0, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(error.1.contains("/winmng-test-missing-default"));
        assert!(error.1.contains("/winmng-test-missing-fallback"));
    }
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
    fn replay_resumes_at_retained_utf8_boundaries_only() {
        let output = Output {
            history: "Việt 🎉".to_owned(),
            total_bytes: 90_000,
            ..Output::default()
        };
        let oldest = output.total_bytes - output.history.len() as u64;
        let before_emoji = output.total_bytes - 4;
        assert_eq!(
            output.replay(Some(before_emoji)),
            (before_emoji, "🎉".into())
        );
        assert_eq!(output.replay(Some(90_000)), (90_000, String::new()));
        for from in [None, Some(0), Some(89_999), Some(u64::MAX)] {
            assert_eq!(output.replay(from), (oldest, output.history.clone()));
        }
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
    #[tokio::test]
    async fn native_pty_lifecycle_resize_and_replay() {
        let state = ShellState::new(&std::env::current_dir().unwrap());
        let session = state
            .create("test-terminal".into(), "admin".into(), true)
            .unwrap();
        assert_eq!(
            session.name,
            if cfg!(windows) {
                "CMD [test]"
            } else {
                "Shell [test]"
            }
        );
        session.resize("110;30").unwrap();
        assert_eq!(lock(&session.master).get_size().unwrap().cols, 110);
        assert!(session.resize("0;30").is_err());
        #[cfg(unix)]
        session
            .input(b"printf '\\156ative-pty-output\\n'\r")
            .await
            .unwrap();
        #[cfg(windows)]
        let mut cursor_reports = 0;
        #[cfg(windows)]
        {
            // ConPTY asks the terminal for its initial cursor position before
            // CMD reads input. Act as xterm does instead of feeding the test
            // command into the outstanding cursor-position response.
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let history = lock(&session.output).history.clone();
                let queries = history.matches("\x1b[6n").count();
                if queries > cursor_reports {
                    for _ in cursor_reports..queries {
                        session.input(b"\x1b[1;1R").await.unwrap();
                    }
                    cursor_reports = queries;
                }
                if history.contains('>') {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "ConPTY failed to show CMD prompt"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            session.input(b"echo native-pty-output\r").await.unwrap();
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let history = lock(&session.output).history.clone();
            #[cfg(windows)]
            {
                let queries = history.matches("\x1b[6n").count();
                for _ in cursor_reports..queries {
                    session.input(b"\x1b[1;1R").await.unwrap();
                }
                cursor_reports = queries;
            }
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
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!lock(&session.output).polling.is_empty());
        assert!(state.remove("test-terminal"));
        assert!(!session.alive.load(Ordering::Acquire));
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn native_pty_preserves_vietnamese_input_and_output() {
        let state = ShellState::new(&std::env::current_dir().unwrap());
        let session = state
            .create("test-vietnamese-terminal".into(), "user".into(), true)
            .unwrap();
        // Wait for the interactive shell's prompt before typing: readline sets
        // up its line editor (and can still be sourcing rc files) after spawn,
        // and input sent too early is discarded or misparsed under load.
        // The pid is passed as an argument, so the echoed command never contains
        // the full marker: only the shell actually executing it can print it.
        let ready = format!("ready-pty-{}", std::process::id());
        session
            .input(format!(
                "printf '\\162eady-pty-%s\\n' {}\r",
                std::process::id()
            ))
            .await
            .unwrap();
        wait_for_history(&session, &ready, "PTY shell did not become ready").await;
        // The emitted marker differs from the echoed command, so this checks
        // actual UTF-8 command execution and PTY output rather than line echo.
        session
            .input("printf '\\156ative: Tiếng Việt Đường truyền 🎉\\n'\r")
            .await
            .unwrap();
        let expected = "native: Tiếng Việt Đường truyền 🎉";
        wait_for_history(&session, expected, "PTY corrupted Vietnamese text").await;
        assert!(state.remove("test-vietnamese-terminal"));
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[tokio::test]
    async fn native_pty_canonical_read_preserves_telex_replacement_and_emoji_erasure() {
        let state = ShellState::new(&std::env::temp_dir());
        let session = state
            .create("test-telex-terminal".into(), "user".into(), true)
            .unwrap();
        for (index, (input, expected)) in
            [("ba\x7fá\x7fash\r", "bash"), ("Việt 🎉\x7f🎈\r", "Việt 🎈")]
                .into_iter()
                .enumerate()
        {
            // read uses the kernel's canonical line discipline rather than
            // Bash readline. Escaping the first marker byte excludes command
            // echo, so only executed output can satisfy these assertions.
            session
                .input(format!(
                    "printf '\\162eady-telex-{index}\\n'; IFS= read -r word; printf '\\162esult-telex-{index}:<%s>\\n' \"$word\"\r"
                ))
                .await
                .unwrap();
            let ready = format!("ready-telex-{index}");
            wait_for_history(&session, &ready, "PTY read did not become ready").await;
            session.input(input).await.unwrap();
            let expected = format!("result-telex-{index}:<{expected}>");
            wait_for_history(&session, &expected, "PTY corrupted a Unicode replacement").await;
        }
        assert!(state.remove("test-telex-terminal"));
    }
}
