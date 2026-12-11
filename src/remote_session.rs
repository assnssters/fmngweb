//! Isolated, explicitly created Linux desktops. No process-wide display
//! environment is changed, and every child belongs to an owned process group.
use super::remote_linux::DesktopEnvironment;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    env, fs,
    io::{Read, Write},
    os::fd::AsRawFd,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt, net::UnixStream, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const MAX_ACTIVE: usize = 4;
const MAX_RETAINED: usize = 16;
const MAX_LINES: usize = 90;
const MAX_LINE_BYTES: usize = 4096;
static MANAGERS: OnceLock<Mutex<Vec<Weak<Inner>>>> = OnceLock::new();

fn executable(name: &str) -> bool {
    env::var_os("PATH").is_some_and(|paths| {
        env::split_paths(&paths).any(|path| {
            fs::metadata(path.join(name)).is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
    })
}

pub fn capabilities() -> Value {
    json!({"create":true,"x11":executable("Xvfb") && executable("ffmpeg"),
        "wayland":executable("sway") && executable("grim"),
        "detail":"X11 requires Xvfb and ffmpeg. Wayland requires sway, grim, and a native Wayland startup command (for example foot)."})
}

struct Data {
    state: &'static str,
    error: Option<String>,
    lines: VecDeque<String>,
    environment: DesktopEnvironment,
}
struct Session {
    id: String,
    kind: String,
    width: u32,
    height: u32,
    created: Instant,
    data: Mutex<Data>,
    stop: AtomicBool,
    worker: Mutex<Option<JoinHandle<()>>>,
}
impl Session {
    fn log(&self, value: impl Into<String>) {
        let mut value = value.into();
        if value.len() > MAX_LINE_BYTES {
            let mut end = MAX_LINE_BYTES;
            while !value.is_char_boundary(end) {
                end -= 1;
            }
            value.truncate(end);
        }
        let mut data = self.data.lock().unwrap_or_else(|e| e.into_inner());
        if data.lines.len() == MAX_LINES {
            data.lines.pop_front();
        }
        data.lines.push_back(value);
    }
    fn finish(&self, state: &'static str, error: Option<String>) {
        if let Some(ref error) = error {
            self.log(error);
        }
        let mut data = self.data.lock().unwrap_or_else(|e| e.into_inner());
        data.state = state;
        data.error = error;
    }
    fn active(&self) -> bool {
        matches!(
            self.data.lock().unwrap_or_else(|e| e.into_inner()).state,
            "starting" | "running"
        )
    }
    fn snapshot(&self) -> Value {
        let data = self.data.lock().unwrap_or_else(|e| e.into_inner());
        json!({"id":self.id,"desktop_session":self.id,"type":self.kind,
            "state":data.state,"error":data.error,"lines":data.lines,
            "created":true,"width":self.width,"height":self.height})
    }
    fn join(&self) {
        if let Some(worker) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = worker.join();
        }
    }
}
struct Inner {
    sessions: Mutex<HashMap<String, Arc<Session>>>,
}
impl Inner {
    fn stop_all(&self) {
        let sessions: Vec<_> = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        for session in &sessions {
            session.stop.store(true, Ordering::Release);
        }
        for session in sessions {
            session.join();
        }
    }
}
pub struct Manager {
    inner: Arc<Inner>,
}
impl Manager {
    pub fn new() -> Self {
        let inner = Arc::new(Inner {
            sessions: Mutex::new(HashMap::new()),
        });
        let mut managers = MANAGERS
            .get_or_init(|| Mutex::new(Vec::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        managers.retain(|item| item.strong_count() > 0);
        managers.push(Arc::downgrade(&inner));
        Self { inner }
    }
    pub fn start(
        &self,
        kind: &str,
        startup: &str,
        width: u32,
        height: u32,
    ) -> Result<Value, String> {
        if !matches!(kind, "x11" | "wayland") {
            return Err("Session type must be x11 or wayland".into());
        }
        if startup.trim().is_empty() || startup.len() > 8192 || startup.contains('\0') {
            return Err("Startup command must contain 1–8192 bytes without NUL".into());
        }
        if width < 320 || height < 200 || width as u64 * height as u64 > super::MAX_CAPTURE_PIXELS {
            return Err(
                "Session dimensions must be at least 320x200 and at most 8 megapixels".into(),
            );
        }
        let mut sessions = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if sessions.values().filter(|s| s.active()).count() >= MAX_ACTIVE {
            return Err("Maximum four created desktop sessions at once".into());
        }
        while sessions.len() >= MAX_RETAINED {
            let oldest = sessions
                .values()
                .filter(|s| !s.active())
                .min_by_key(|s| s.created)
                .map(|s| s.id.clone());
            if let Some(oldest) = oldest {
                sessions.remove(&oldest);
            } else {
                break;
            }
        }
        let id = crate::random_id()[..32].to_owned();
        let runtime = env::temp_dir().join(format!("winmng-desktop-{id}"));
        let mut environment = DesktopEnvironment {
            backend: kind.into(),
            runtime_dir: Some(runtime.to_string_lossy().into_owned()),
            dimensions: Some((width, height)),
            ..Default::default()
        };
        if unsafe { libc::geteuid() } == 0 {
            let (uid, gid, home) = unprivileged_identity();
            environment.uid = Some(uid);
            environment.gid = Some(gid);
            environment.home = Some(home);
        }
        if kind == "x11" {
            let display = (100..1000)
                .find(|n| {
                    let value = format!(":{n}");
                    !Path::new(&format!("/tmp/.X11-unix/X{n}")).exists()
                        && !Path::new(&format!("/tmp/.X{n}-lock")).exists()
                        && !sessions.values().any(|s| {
                            s.active()
                                && s.data
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .environment
                                    .display
                                    .as_deref()
                                    == Some(value.as_str())
                        })
                })
                .ok_or("No unused X11 display number is available")?;
            environment.display = Some(format!(":{display}"));
            environment.xauthority =
                Some(runtime.join("Xauthority").to_string_lossy().into_owned());
        }
        let session = Arc::new(Session {
            id: id.clone(),
            kind: kind.into(),
            width,
            height,
            created: Instant::now(),
            data: Mutex::new(Data {
                state: "starting",
                error: None,
                lines: VecDeque::new(),
                environment,
            }),
            stop: AtomicBool::new(false),
            worker: Mutex::new(None),
        });
        sessions.insert(id, session.clone());
        let worker_session = session.clone();
        let startup = startup.to_owned();
        let worker = thread::Builder::new()
            .name("desktop-session".into())
            .spawn(move || run_session(worker_session, startup, runtime));
        match worker {
            Ok(worker) => *session.worker.lock().unwrap_or_else(|e| e.into_inner()) = Some(worker),
            Err(error) => session.finish(
                "failed",
                Some(format!("Cannot start desktop supervisor: {error}")),
            ),
        }
        drop(sessions);
        // Return the id immediately so the caller can open the live log while
        // the compositor and startup command are still becoming ready.
        Ok(session.snapshot())
    }
    pub fn list(&self) -> Vec<Value> {
        let sessions = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut ordered: Vec<_> = sessions.values().collect();
        ordered.sort_by_key(|s| s.created);
        ordered.into_iter().map(|s| s.snapshot()).collect()
    }
    pub fn get(&self, id: &str) -> Option<Value> {
        self.inner
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .map(|s| s.snapshot())
    }
    pub fn stop(&self, id: &str) -> Option<Value> {
        let session = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()?;
        session.stop.store(true, Ordering::Release);
        session.join();
        Some(session.snapshot())
    }
    pub fn environment(&self, id: &str) -> Result<DesktopEnvironment, String> {
        let session = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
            .ok_or("Created desktop session does not exist")?;
        let data = session.data.lock().unwrap_or_else(|e| e.into_inner());
        if data.state != "running" {
            return Err(data
                .error
                .clone()
                .unwrap_or_else(|| format!("Created desktop session is {}", data.state)));
        }
        Ok(data.environment.clone())
    }
    pub fn monitors(&self) -> Vec<Value> {
        let sessions = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        sessions.values().filter(|s| s.data.lock().unwrap_or_else(|e| e.into_inner()).state == "running").map(|s|
            json!({"desktop_session":s.id,"session_id":null,"monitor":1,"type":"created","label":format!("[Created {}] {} ({}x{})",s.kind,s.id.chars().take(8).collect::<String>(),s.width,s.height),"width":s.width,"height":s.height,"left":0,"top":0})
        ).collect()
    }
}
impl Drop for Manager {
    fn drop(&mut self) {
        self.inner.stop_all();
    }
}
impl Default for Manager {
    fn default() -> Self {
        Self::new()
    }
}
pub fn shutdown_all() {
    let managers: Vec<_> = MANAGERS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter_map(Weak::upgrade)
        .collect();
    for manager in managers {
        manager.stop_all();
    }
}

struct Process {
    child: Child,
    group: i32,
    status: Option<ExitStatus>,
    reader_stop: Arc<AtomicBool>,
    readers: Vec<JoinHandle<()>>,
    terminated: bool,
}
impl Process {
    fn start(mut command: Command, session: &Arc<Session>, label: &str) -> Result<Self, String> {
        command
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = command.spawn().map_err(|e| format!("Start {label}: {e}"))?;
        let group = child.id() as i32;
        let mut process = Self {
            child,
            group,
            status: None,
            reader_stop: Arc::new(AtomicBool::new(false)),
            readers: Vec::new(),
            terminated: false,
        };
        if let Some(stdout) = process.child.stdout.take() {
            process.readers.push(stream_log(
                stdout,
                session.clone(),
                label,
                process.reader_stop.clone(),
            )?);
        }
        if let Some(stderr) = process.child.stderr.take() {
            process.readers.push(stream_log(
                stderr,
                session.clone(),
                label,
                process.reader_stop.clone(),
            )?);
        }
        Ok(process)
    }
    fn exited(&mut self) -> Result<Option<ExitStatus>, String> {
        if self.status.is_none() {
            self.status = self
                .child
                .try_wait()
                .map_err(|e| format!("Check desktop process: {e}"))?;
        }
        Ok(self.status)
    }
    fn alive(&self) -> bool {
        unsafe { libc::kill(-self.group, 0) == 0 }
    }
    fn terminate(&mut self) {
        if self.terminated {
            return;
        }
        self.terminated = true;
        unsafe {
            libc::kill(-self.group, libc::SIGTERM);
        }
        let until = Instant::now() + Duration::from_millis(400);
        while self.alive() && Instant::now() < until {
            let _ = self.exited();
            thread::sleep(Duration::from_millis(20));
        }
        unsafe {
            libc::kill(-self.group, libc::SIGKILL);
        }
        let _ = self.child.wait();
        self.reader_stop.store(true, Ordering::Release);
        for reader in self.readers.drain(..) {
            let _ = reader.join();
        }
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        self.terminate();
    }
}
fn stream_log(
    mut stream: impl Read + AsRawFd + Send + 'static,
    session: Arc<Session>,
    label: &str,
    stop: Arc<AtomicBool>,
) -> Result<JoinHandle<()>, String> {
    let flags = unsafe { libc::fcntl(stream.as_raw_fd(), libc::F_GETFL) };
    if flags < 0
        || unsafe { libc::fcntl(stream.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
    {
        return Err(format!(
            "Prepare desktop log pipe: {}",
            std::io::Error::last_os_error()
        ));
    }
    let label = label.to_owned();
    thread::Builder::new()
        .name("desktop-log".into())
        .spawn(move || {
            let mut buffer = [0u8; 1024];
            let mut line = Vec::with_capacity(MAX_LINE_BYTES);
            let mut truncated = false;
            let mut drained = 0usize;
            loop {
                let count = match stream.read(&mut buffer) {
                    Ok(0) => break,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(20));
                        continue;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                    Ok(count) => count,
                };
                for byte in &buffer[..count] {
                    if *byte == b'\n' {
                        let text = String::from_utf8_lossy(&line);
                        session.log(format!(
                            "[{label}] {}{}",
                            text.trim_end_matches('\r'),
                            if truncated { " …" } else { "" }
                        ));
                        line.clear();
                        truncated = false;
                    } else if line.len() < MAX_LINE_BYTES {
                        line.push(*byte);
                    } else {
                        truncated = true;
                    }
                }
                if stop.load(Ordering::Acquire) {
                    drained += count;
                    if drained >= 64 * 1024 {
                        break;
                    }
                }
            }
            if !line.is_empty() {
                session.log(format!(
                    "[{label}] {}{}",
                    String::from_utf8_lossy(&line),
                    if truncated { " …" } else { "" }
                ));
            }
        })
        .map_err(|error| format!("Start desktop log reader: {error}"))
}
struct RuntimeDir(PathBuf);
impl Drop for RuntimeDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn prepare_dir(path: &Path) -> Result<RuntimeDir, String> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .mode(0o700)
        .create(path)
        .map_err(|e| format!("Create private desktop runtime: {e}"))?;
    let guard = RuntimeDir(path.to_owned());
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("Secure desktop runtime: {e}"))?;
    Ok(guard)
}
fn xauthority(path: &Path, display: &str) -> Result<(), String> {
    let mut record = Vec::new();
    record.extend_from_slice(&65535u16.to_be_bytes()); // FamilyWild: local/private display only.
    let cookie = crate::random_id();
    let cookie: Vec<u8> = cookie
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .take(16)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap_or("00"), 16).unwrap_or(0))
        .collect();
    for field in [
        b"".as_slice(),
        display.trim_start_matches(':').as_bytes(),
        b"MIT-MAGIC-COOKIE-1".as_slice(),
        cookie.as_slice(),
    ] {
        record.extend_from_slice(&(field.len() as u16).to_be_bytes());
        record.extend_from_slice(field);
    }
    let mut options = fs::OpenOptions::new();
    use std::os::unix::fs::OpenOptionsExt;
    options.write(true).create_new(true).mode(0o600);
    options
        .open(path)
        .and_then(|mut f| f.write_all(&record))
        .map_err(|e| format!("Write X11 authentication: {e}"))
}
fn apply_environment(command: &mut Command, environment: &DesktopEnvironment) {
    command
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("XAUTHORITY")
        .env_remove("SWAYSOCK");
    for (key, value) in [
        ("DISPLAY", &environment.display),
        ("WAYLAND_DISPLAY", &environment.wayland_display),
        ("XDG_RUNTIME_DIR", &environment.runtime_dir),
        ("XAUTHORITY", &environment.xauthority),
    ] {
        if let Some(value) = value {
            command.env(key, value);
        }
    }
    if let Some(home) = &environment.home {
        command.env("HOME", home);
        if Path::new(home).is_dir() {
            command.current_dir(home);
        }
    }
    apply_identity(command, environment);
}
fn apply_identity(command: &mut Command, environment: &DesktopEnvironment) {
    let (Some(uid), Some(gid)) = (environment.uid, environment.gid) else {
        return;
    };
    // Keep the manager privileged while running the private Wayland tree as
    // the invoking user, or as nobody when the manager was started directly.
    unsafe {
        command.pre_exec(move || {
            if libc::setgroups(0, std::ptr::null()) != 0
                || libc::setgid(gid) != 0
                || libc::setuid(uid) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}
fn unprivileged_identity() -> (u32, u32, String) {
    let requested_uid = env::var("SUDO_UID")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|uid| *uid > 0);
    if let Some(uid) = requested_uid
        && let Ok(passwd) = fs::read_to_string("/etc/passwd")
    {
        for line in passwd.lines() {
            let fields: Vec<_> = line.split(':').collect();
            if fields.len() >= 7
                && fields[2].parse::<u32>().ok() == Some(uid)
                && let Ok(gid) = fields[3].parse::<u32>()
            {
                let home = Path::new(fields[5]);
                let home = if home.is_dir() {
                    home.to_string_lossy().into_owned()
                } else {
                    "/tmp".into()
                };
                return (uid, gid, home);
            }
        }
    }
    (65534, 65534, "/tmp".into())
}
fn chown_runtime(path: &Path, environment: &DesktopEnvironment) -> Result<(), String> {
    let (Some(uid), Some(gid)) = (environment.uid, environment.gid) else {
        return Ok(());
    };
    chown_path(path, uid, gid)
}
fn chown_path(path: &Path, uid: u32, gid: u32) -> Result<(), String> {
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| "Invalid private runtime path")?;
    if unsafe { libc::chown(path.as_ptr(), uid, gid) } != 0 {
        return Err(format!(
            "Assign desktop resource to desktop user: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}
fn socket_ready(path: &Path) -> bool {
    UnixStream::connect(path).is_ok()
}
fn run_session(session: Arc<Session>, startup: String, runtime: PathBuf) {
    let result = run_session_inner(&session, &startup, &runtime);
    if let Err(error) = result {
        session.finish("failed", Some(error));
    } else {
        session.finish("stopped", None);
    }
}
fn run_session_inner(session: &Arc<Session>, startup: &str, runtime: &Path) -> Result<(), String> {
    let required = if session.kind == "x11" {
        ["Xvfb", "ffmpeg"]
    } else {
        ["sway", "grim"]
    };
    for program in required {
        if !executable(program) {
            return Err(format!(
                "{program} is required to create and capture a {} session",
                session.kind
            ));
        }
    }
    let _runtime = prepare_dir(runtime)?;
    let mut environment = session
        .data
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .environment
        .clone();
    let mut command;
    if session.kind == "x11" {
        let display = environment
            .display
            .as_deref()
            .ok_or("Missing X11 display")?;
        let auth = environment
            .xauthority
            .as_deref()
            .ok_or("Missing X11 authentication path")?;
        xauthority(Path::new(auth), display)?;
        if let (Some(uid), Some(gid)) = (environment.uid, environment.gid) {
            chown_path(Path::new(auth), uid, gid)?;
        }
        command = Command::new("Xvfb");
        command.args([
            display,
            "-screen",
            "0",
            &format!("{}x{}x24", session.width, session.height),
            "-nolisten",
            "tcp",
            "-noreset",
            "-auth",
            auth,
        ]);
        session.log(format!("Creating X11 desktop {display}"));
    } else {
        let config = runtime.join("sway.conf");
        fs::write(
            &config,
            format!(
                "xwayland disable\noutput * resolution {}x{}\nseat seat0 fallback true\n",
                session.width, session.height
            ),
        )
        .map_err(|e| format!("Write headless Wayland configuration: {e}"))?;
        command = Command::new("sway");
        command.args(["--unsupported-gpu", "-c"]).arg(config);
        command
            .env("WLR_BACKENDS", "headless")
            .env("WLR_HEADLESS_OUTPUTS", "1")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env("WLR_RENDERER", "pixman");
        session.log("Creating headless Wayland desktop (sway/wlroots; grim screencopy)");
    }
    if let Some(uid) = environment.uid {
        session.log(format!(
            "Running desktop and startup as unprivileged uid {uid}"
        ));
        chown_runtime(runtime, &environment)?;
    }
    apply_environment(&mut command, &environment);
    let mut server = Process::start(
        command,
        session,
        if session.kind == "x11" {
            "Xvfb"
        } else {
            "sway"
        },
    )?;
    let until = Instant::now() + Duration::from_secs(7);
    loop {
        if session.stop.load(Ordering::Acquire) || super::STOPPING.load(Ordering::Acquire) {
            return Ok(());
        }
        if let Some(status) = server.exited()? {
            return Err(format!("Desktop server exited before startup ({status})"));
        }
        let ready = if session.kind == "x11" {
            let display = environment
                .display
                .as_deref()
                .unwrap_or(":0")
                .trim_start_matches(':');
            socket_ready(Path::new(&format!("/tmp/.X11-unix/X{display}")))
        } else {
            let socket = fs::read_dir(runtime).ok().and_then(|entries| {
                entries.filter_map(Result::ok).find(|entry| {
                    entry.file_name().to_str().is_some_and(|name| {
                        name.starts_with("wayland-") && !name.ends_with(".lock")
                    }) && socket_ready(&entry.path())
                })
            });
            if let Some(socket) = socket {
                environment.wayland_display =
                    Some(socket.file_name().to_string_lossy().into_owned());
                true
            } else {
                false
            }
        };
        if ready {
            break;
        }
        if Instant::now() >= until {
            return Err("Desktop server did not create its display socket within 7 seconds".into());
        }
        thread::sleep(Duration::from_millis(50));
    }
    session
        .data
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .environment = environment.clone();
    let mut command = Command::new("sh");
    command.args(["-c", startup]);
    apply_environment(&mut command, &environment);
    if let Some(home) = environment
        .home
        .as_ref()
        .filter(|home| Path::new(home).is_dir())
    {
        command.current_dir(home);
    } else if environment.home.is_none()
        && let Some(home) = env::var_os("HOME").filter(|home| Path::new(home).is_dir())
    {
        command.current_dir(home);
    }
    session.log("Starting user xstartup command");
    let mut startup = Process::start(command, session, "xstartup")?;
    let began = Instant::now();
    loop {
        if session.stop.load(Ordering::Acquire) || super::STOPPING.load(Ordering::Acquire) {
            session.log("Stopping created desktop and xstartup process group");
            return Ok(());
        }
        if let Some(status) = server.exited()? {
            return Err(format!(
                "Desktop server exited ({status}); stopped xstartup"
            ));
        }
        if let Some(status) = startup.exited()? {
            if !status.success() {
                return Err(format!(
                    "xstartup failed ({status}); stopped created {} desktop",
                    session.kind
                ));
            }
            if !startup.alive() {
                if began.elapsed() < Duration::from_millis(500) {
                    return Err("xstartup exited before the desktop became ready; keep the desktop command running (for example exec xterm)".into());
                }
                session.log("xstartup finished; stopped created desktop");
                return Ok(());
            }
        }
        if began.elapsed() >= Duration::from_millis(500) {
            let starting =
                session.data.lock().unwrap_or_else(|e| e.into_inner()).state == "starting";
            if starting {
                super::remote_linux::Capturer::new_backend_in(
                    1,
                    0.1,
                    &environment.backend,
                    &environment,
                )
                .and_then(|mut capturer| capturer.frame().map(|_| ()))
                .map_err(|error| {
                    format!("Created desktop capture failed: {error}; stopped desktop and xstartup")
                })?;
                session.data.lock().unwrap_or_else(|e| e.into_inner()).state = "running";
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
}
