//! Manifest based native modules, bounded output, streamed uploads and confined files.
#[path = "store.rs"]
mod store;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::StatusCode,
    response::{Html, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::Read,
    path::{Component, Path as FsPath, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    fs,
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    sync::{Mutex, OwnedMutexGuard, OwnedSemaphorePermit, RwLock, Semaphore},
    task::JoinHandle,
};

use crate::common::fs::replace_file;
#[cfg(windows)]
use crate::common::windows_job;
use crate::{ApiError, AppState};
#[path = "qemu.rs"]
mod qemu;
type Result<T> = std::result::Result<T, ApiError>;
const MAX_LOG_BYTES: usize = 80_000;
const MAX_LOG_LINE: usize = 8_000;
const MAX_ARCHIVE_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_EDIT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_MODULES: usize = 64;
const MAX_PACKAGE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_PRESERVED_FILES: usize = 100_000;

#[derive(Default)]
struct LogBuffer {
    lines: VecDeque<String>,
    bytes: usize,
}
impl LogBuffer {
    fn push(&mut self, line: &str) {
        let mut line = line.to_owned();
        if line.len() > MAX_LOG_LINE {
            let mut cut = MAX_LOG_LINE;
            while !line.is_char_boundary(cut) {
                cut -= 1;
            }
            line.truncate(cut);
            line.push_str(" [truncated]");
        }
        self.bytes += line.len();
        self.lines.push_back(line);
        while self.lines.len() > 300 || self.bytes > MAX_LOG_BYTES {
            if let Some(old) = self.lines.pop_front() {
                self.bytes -= old.len();
            }
        }
    }
}

type SharedLog = Arc<RwLock<LogBuffer>>;

struct ModuleProcess {
    child: Child,
    pid: Option<u32>,
    readers: Vec<JoinHandle<()>>,
    #[cfg(windows)]
    job: Option<windows_job::Job>,
}
impl ModuleProcess {
    async fn new(child: Child) -> Result<Self> {
        #[cfg(windows)]
        let mut child = child;
        #[cfg(windows)]
        let job = match windows_job::Job::assign(
            child.raw_handle().expect("newly spawned Windows process"),
        ) {
            Ok(job) => Some(job),
            // An immediate command may have exited before job assignment. Its
            // exit/output still belong to this action and must remain usable.
            Err(_) if child.try_wait()?.is_some() => None,
            Err(error) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err(error.into());
            }
        };
        Ok(Self {
            pid: child.id(),
            child,
            readers: Vec::with_capacity(2),
            #[cfg(windows)]
            job,
        })
    }
}
impl Drop for ModuleProcess {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.terminate();
        }
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
        let _ = self.child.start_kill();
        for reader in &self.readers {
            reader.abort();
        }
    }
}

pub struct ModulesState {
    root: PathBuf,
    qemu_sessions: Mutex<HashMap<String, qemu::Session>>,
    operations: std::sync::Mutex<HashMap<String, Arc<Mutex<()>>>>,
    installation: Arc<Semaphore>,
    processes: Mutex<HashMap<String, ModuleProcess>>,
    logs: RwLock<HashMap<String, SharedLog>>,
    shutting_down: AtomicBool,
    client: reqwest::Client,
}

impl ModulesState {
    pub fn new(root: &FsPath) -> Self {
        Self {
            root: root.join("modules"),
            qemu_sessions: Mutex::new(HashMap::new()),
            operations: std::sync::Mutex::new(HashMap::new()),
            installation: Arc::new(Semaphore::new(1)),
            processes: Mutex::new(HashMap::new()),
            logs: RwLock::new(HashMap::new()),
            shutting_down: AtomicBool::new(false),
            client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(20))
                .timeout(Duration::from_secs(600))
                .pool_max_idle_per_host(2)
                .build()
                .unwrap_or_default(),
        }
    }
    /// Fail promptly instead of queuing clicks behind a long action/download.
    /// Separate module locks keep unrelated modules responsive.
    fn operation(&self, id: &str) -> Result<OwnedMutexGuard<()>> {
        validate_id(id)?;
        let key = module_key(id, cfg!(windows));
        let mut operations = self
            .operations
            .lock()
            .map_err(|_| bad("module operation lock is unavailable"))?;
        operations.retain(|_, operation| Arc::strong_count(operation) > 1);
        if operations.len() >= MAX_MODULES && !operations.contains_key(&key) {
            return Err(conflict("Too many module operations; retry shortly"));
        }
        operations
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
            .try_lock_owned()
            .map_err(|_| conflict("Module is busy; wait for its current action to finish"))
    }
    fn package_slot(&self) -> Result<OwnedSemaphorePermit> {
        self.installation
            .clone()
            .try_acquire_owned()
            .map_err(|_| conflict("Another module install or update is in progress"))
    }
    fn dir(&self, id: &str) -> Result<PathBuf> {
        validate_id(id)?;
        let base = self.root.canonicalize()?;
        if std::fs::symlink_metadata(self.root.join(id))?
            .file_type()
            .is_symlink()
        {
            return Err(bad("module directory cannot be a symbolic link"));
        }
        let dir = self.root.join(id).canonicalize()?;
        if dir == base || !dir.starts_with(base) || !dir.is_dir() {
            return Err(bad("invalid module directory"));
        }
        Ok(dir)
    }
    pub(super) async fn manifest(&self, id: &str) -> Result<Value> {
        let path = resolve(&self.dir(id)?, "manifest.json")?;
        let bytes = read_limited(&path, 1024 * 1024, "manifest").await?;
        let m: Value = serde_json::from_slice(&bytes)?;
        if !m.is_object() {
            return Err(bad("manifest must be a JSON object"));
        }
        Ok(m)
    }
    async fn config(&self, id: &str) -> Result<Value> {
        let manifest = self.manifest(id).await?;
        let mut config = manifest["config"].as_object().cloned().unwrap_or_default();
        if let Some(fields) = manifest["ui"]["fields"].as_array() {
            for field in fields {
                if let Some(key) = field["key"].as_str().or_else(|| field["name"].as_str()) {
                    if let Some(default) = field.get("default") {
                        config
                            .entry(key.to_owned())
                            .or_insert_with(|| default.clone());
                    } else if matches!(field["type"].as_str(), Some("toggle" | "checkbox")) {
                        config.entry(key.to_owned()).or_insert(Value::Bool(false));
                    }
                }
            }
        }
        let path = resolve(&self.dir(id)?, "module_config.json")?;
        match read_limited(&path, 1024 * 1024, "module config").await {
            Ok(bytes) => {
                let value: Value = serde_json::from_slice(&bytes)?;
                config.extend(
                    value
                        .as_object()
                        .ok_or_else(|| bad("config must be an object"))?
                        .clone(),
                );
            }
            Err(e) if e.0 == StatusCode::NOT_FOUND => {}
            Err(e) => return Err(e),
        }
        Ok(Value::Object(config))
    }
    async fn save_config(&self, id: &str, value: &Value) -> Result<()> {
        let dir = self.dir(id)?;
        let serialized = serde_json::to_vec_pretty(value)?;
        if serialized.len() > 1024 * 1024 {
            return Err(bad("module config too large"));
        }
        let tmp = dir.join(format!(".config-{}.tmp", crate::random_id()));
        let _guard = TempFile(tmp.clone());
        fs::write(&tmp, serialized).await?;
        replace_file(&tmp, &resolve(&dir, "module_config.json")?).await
    }
    async fn action_log(&self, id: &str) -> Result<SharedLog> {
        let key = module_key(id, cfg!(windows));
        // Keep the same process -> logs lock order as process startup. A log
        // still held by a foreground action/reader belongs to that active run.
        let processes = self.processes.lock().await;
        let mut logs = self.logs.write().await;
        if let Some(log) = logs.get(&key) {
            return Ok(log.clone());
        }
        if logs.len() >= 128 {
            let stale = logs
                .iter()
                .find(|(id, log)| !processes.contains_key(*id) && Arc::strong_count(log) == 1)
                .map(|(id, _)| id.clone())
                .ok_or_else(|| conflict("Too many active module output streams"))?;
            logs.remove(&stale);
        }
        let log = Arc::new(RwLock::new(LogBuffer::default()));
        logs.insert(key, log.clone());
        Ok(log)
    }
    async fn is_running(&self, id: &str) -> bool {
        let key = module_key(id, cfg!(windows));
        let finished = {
            let mut processes = self.processes.lock().await;
            if let Some(process) = processes.get_mut(&key)
                && matches!(process.child.try_wait(), Ok(None))
            {
                return true;
            }
            processes.remove(&key)
        };
        if let Some(process) = finished {
            finish_process(process).await;
        }
        false
    }
    async fn start(self: &Arc<Self>, id: &str) -> Result<Value> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(bad("module manager is shutting down"));
        }
        if self.is_running(id).await {
            return Ok(json!({"status":"ok","message":"already running"}));
        }
        let manifest = self.manifest(id).await?;
        let dir = self.dir(id)?;
        let entry = manifest["entry"]
            .as_str()
            .ok_or_else(|| bad("entry is required"))?;
        let path = resolve(&dir, entry)?;
        if !path.is_file() {
            return Err(notfound(format!("entry not found: {entry}")));
        }
        let command = module_command(&manifest, &path)?;
        self.spawn_background(id, command, dir).await
    }
    async fn spawn_background(
        self: &Arc<Self>,
        id: &str,
        mut command: Command,
        dir: PathBuf,
    ) -> Result<Value> {
        let key = module_key(id, cfg!(windows));
        command
            .current_dir(dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x08000000);
        #[cfg(unix)]
        command.process_group(0);
        let mut children = self.processes.lock().await;
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(bad("module manager is shutting down"));
        }
        if children.contains_key(&key) {
            return Ok(json!({"status":"ok","message":"already running"}));
        }
        if children.len() >= MAX_MODULES {
            return Err(bad("too many running modules"));
        }
        let mut logs = self.logs.write().await;
        if logs.len() >= 128 && !logs.contains_key(&key) {
            let stale = logs
                .iter()
                .find(|(module_id, log)| {
                    !children.contains_key(*module_id) && Arc::strong_count(log) == 1
                })
                .map(|(module_id, _)| module_id.clone())
                .ok_or_else(|| conflict("Too many active module output streams"))?;
            logs.remove(&stale);
        }
        let mut process = ModuleProcess::new(command.spawn()?).await?;
        let pid = process.pid;
        let output = Arc::new(RwLock::new(LogBuffer::default()));
        if let Some(out) = process.child.stdout.take() {
            process
                .readers
                .push(tokio::spawn(capture_logs(output.clone(), out, false)));
        }
        if let Some(err) = process.child.stderr.take() {
            process
                .readers
                .push(tokio::spawn(capture_logs(output.clone(), err, true)));
        }
        logs.insert(key.clone(), output);
        drop(logs);
        children.insert(key.clone(), process);
        // A task holds only a Weak reference between ticks: dropping a manager
        // must release its children, readers and log buffers without shutdown().
        let state = Arc::downgrade(self);
        let module_id = key;
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let Some(state) = state.upgrade() else {
                    break;
                };
                let finished = {
                    let mut children = state.processes.lock().await;
                    let Some(process) = children.get_mut(&module_id) else {
                        break;
                    };
                    if process.pid != pid {
                        break;
                    }
                    if matches!(process.child.try_wait(), Ok(None)) {
                        continue;
                    }
                    children.remove(&module_id)
                };
                if let Some(process) = finished {
                    finish_process(process).await;
                }
                break;
            }
        });
        Ok(json!({"status":"ok"}))
    }
    async fn spawn_background_action(
        &self,
        id: &str,
        mut command: Command,
        dir: PathBuf,
        output: SharedLog,
    ) -> Result<()> {
        command
            .current_dir(dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x08000000);
        #[cfg(unix)]
        command.process_group(0);
        let mut processes = self.processes.lock().await;
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(bad("module manager is shutting down"));
        }
        if processes.len() >= MAX_MODULES {
            return Err(bad("too many running modules"));
        }
        // Never replace a running entry: dropping the old ModuleProcess would
        // kill its process group. Repeated actions reuse the running one.
        let key = module_key(id, cfg!(windows));
        if processes.contains_key(&key) {
            return Err(bad(format!("module {id} is already running ({key})")));
        }
        let mut process = ModuleProcess::new(command.spawn()?).await?;
        if let Some(stdout) = process.child.stdout.take() {
            process
                .readers
                .push(tokio::spawn(capture_logs(output.clone(), stdout, false)));
        }
        if let Some(stderr) = process.child.stderr.take() {
            process
                .readers
                .push(tokio::spawn(capture_logs(output, stderr, true)));
        }
        processes.insert(module_key(id, cfg!(windows)), process);
        Ok(())
    }
    async fn stop(&self, id: &str) -> Result<()> {
        validate_id(id)?;
        self.qemu_sessions
            .lock()
            .await
            .remove(&module_key(id, cfg!(windows)));
        // Never hold the shared map lock while waiting on OS processes or pipes.
        let process = {
            self.processes
                .lock()
                .await
                .remove(&module_key(id, cfg!(windows)))
        };
        if let Some(process) = process {
            finish_process(process).await;
        }
        Ok(())
    }
    pub async fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::Release);
        self.qemu_sessions.lock().await.clear();
        let processes: Vec<_> = self
            .processes
            .lock()
            .await
            .drain()
            .map(|(_, process)| process)
            .collect();
        // Reap independent children concurrently so shutdown time does not grow
        // by the Windows tree-kill timeout for every running module.
        let mut finishing: futures_util::stream::FuturesUnordered<_> =
            processes.into_iter().map(finish_process).collect();
        use futures_util::StreamExt;
        while finishing.next().await.is_some() {}
    }
}

async fn finish_process(mut process: ModuleProcess) {
    #[cfg(unix)]
    if let Some(pid) = process.pid {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
        process.pid = None;
    }
    #[cfg(windows)]
    if let Some(job) = &process.job {
        // The job survives an exited parent and owns only this action's tree;
        // PID-based taskkill can miss descendants or target a reused PID.
        job.terminate();
    }
    let _ = process.child.kill().await;
    let _ = process.child.wait().await;
    // Drain the final output, then close inherited pipes from detached children.
    for mut reader in process.readers.drain(..) {
        if tokio::time::timeout(Duration::from_millis(250), &mut reader)
            .await
            .is_err()
        {
            reader.abort();
            let _ = reader.await;
        }
    }
    process.pid = None; // Do not kill a process group twice from Drop.
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, message.into())
}
fn conflict(message: impl Into<String>) -> ApiError {
    ApiError(StatusCode::CONFLICT, message.into())
}
fn notfound(message: impl Into<String>) -> ApiError {
    ApiError(StatusCode::NOT_FOUND, message.into())
}
fn id(v: &Value) -> Result<&str> {
    let id = v["id"].as_str().unwrap_or("").trim();
    validate_id(id)?;
    Ok(id)
}
fn query_id(q: &HashMap<String, String>) -> Result<&str> {
    let id = q.get("id").map(String::as_str).unwrap_or("").trim();
    validate_id(id)?;
    Ok(id)
}
fn validate_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id.len() > 120
        || id.starts_with('.')
        || (cfg!(windows) && !portable_component(id))
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
    {
        return Err(bad("invalid module id"));
    }
    Ok(())
}
fn module_key(id: &str, windows: bool) -> String {
    if windows {
        id.to_ascii_lowercase()
    } else {
        id.to_owned()
    }
}
fn protected_root_name(name: &std::ffi::OsStr, windows: bool) -> bool {
    let name = name.to_string_lossy();
    let name = module_key(&name, windows);
    matches!(name.as_str(), "module_config.json" | "data")
}
fn portable_component(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|c| c.is_control() || ":*?\"<>|\\".contains(c))
    {
        return false;
    }
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !(stem.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && matches!(stem.as_bytes()[3], b'1'..=b'9'))
}
fn filename(name: &str) -> Result<String> {
    let name = if cfg!(windows) {
        name.rsplit(['/', '\\']).next()
    } else {
        name.rsplit('/').next()
    }
    .unwrap_or("");
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.len() > 255
        || name.chars().any(|c| {
            c == '\0' || c == '/' || (cfg!(windows) && (c.is_control() || ":*?\"<>|\\".contains(c)))
        })
    {
        return Err(bad("invalid filename"));
    }
    Ok(name.to_owned())
}
/// Follow an existing parent to its canonical destination before testing ancestry.
/// This also protects writes to not-yet-created descendants of symbolic links.
fn resolve(base: &FsPath, relative: &str) -> Result<PathBuf> {
    let norm = if cfg!(windows) {
        relative.replace('\\', "/")
    } else {
        relative.to_owned()
    };
    let rel = FsPath::new(&norm);
    if rel.is_absolute()
        || (cfg!(windows) && norm.contains(':'))
        || rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(bad("Invalid path"));
    }
    let base = base.canonicalize()?;
    let target = base.join(rel);
    let mut existing = target.as_path();
    let mut missing = Vec::new();
    while !existing.exists() {
        if std::fs::symlink_metadata(existing).is_ok() {
            return Err(bad("broken symlink in path"));
        }
        if let Some(name) = existing.file_name() {
            missing.push(name.to_os_string());
        }
        existing = existing.parent().ok_or_else(|| bad("Invalid path"))?;
    }
    let canonical = existing.canonicalize()?;
    if !canonical.starts_with(&base) {
        return Err(bad("path escapes module directory"));
    }
    let mut resolved = canonical;
    for component in missing.into_iter().rev() {
        resolved.push(component);
    }
    Ok(resolved)
}
fn relative_path(base: &FsPath, path: &FsPath) -> String {
    let path = path.strip_prefix(base).unwrap_or(path).to_string_lossy();
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.into_owned()
    }
}

fn non_root(base: &FsPath, path: &FsPath) -> Result<()> {
    if path == base || path.canonicalize().ok().as_deref() == Some(base) {
        return Err(bad("module root cannot be modified through this endpoint"));
    }
    Ok(())
}
fn module_command(m: &Value, entry: &FsPath) -> Result<Command> {
    let runtime = &m["runtime"];
    let mut c = if let Some(r) = runtime.as_str() {
        if r == "native" || r.is_empty() {
            Command::new(entry)
        } else {
            let mut c = Command::new(r);
            c.arg(entry);
            c
        }
    } else if let Some(args) = runtime.as_array() {
        let program = args
            .first()
            .and_then(Value::as_str)
            .ok_or_else(|| bad("runtime must contain a program"))?;
        let mut c = Command::new(program);
        for a in &args[1..] {
            c.arg(
                a.as_str()
                    .ok_or_else(|| bad("runtime arguments must be strings"))?,
            );
        }
        c.arg(entry);
        c
    } else {
        #[cfg(windows)]
        let c = if entry
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| x.eq_ignore_ascii_case("cmd") || x.eq_ignore_ascii_case("bat"))
        {
            let mut c = Command::new("cmd.exe");
            c.arg("/C").arg(entry);
            c
        } else {
            Command::new(entry)
        };
        #[cfg(not(windows))]
        let c = if entry.extension().and_then(|x| x.to_str()) == Some("sh") {
            let mut c = Command::new("sh");
            c.arg(entry);
            c
        } else {
            Command::new(entry)
        };
        c
    };
    if let Some(args) = m["args"].as_array() {
        for a in args {
            c.arg(
                a.as_str()
                    .ok_or_else(|| bad("module args must be strings"))?,
            );
        }
    }
    Ok(c)
}

fn platform() -> Value {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "x86",
        "arm" => "arm",
        other => other,
    };
    json!({"os":std::env::consts::OS,"arch":arch,"exe":if cfg!(windows){".exe"}else{""}})
}

fn expand(value: &str, config: &Value) -> Result<String> {
    let p = platform();
    let mut text = value
        .replace("$os", p["os"].as_str().unwrap_or(""))
        .replace("$arch", p["arch"].as_str().unwrap_or(""))
        .replace("$exe", p["exe"].as_str().unwrap_or(""));
    let mut offset = 0;
    while let Some(found) = text[offset..].find("$config.") {
        let start = offset + found;
        let key_start = start + "$config.".len();
        let length = text[key_start..]
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        if length == 0 {
            return Err(bad("empty config substitution"));
        }
        let end = key_start + length;
        let value = config
            .get(&text[key_start..end])
            .ok_or_else(|| bad("missing action config value"))?;
        let replacement = match value {
            Value::String(value) => value.clone(),
            Value::Null => String::new(),
            Value::Bool(_) | Value::Number(_) => value.to_string(),
            _ => return Err(bad("action config values must be scalar")),
        };
        text.replace_range(start..end, &replacement);
        offset = start + replacement.len();
    }
    if text.len() > 64 * 1024 {
        return Err(bad("expanded action value too large"));
    }
    Ok(text)
}

fn action_command(
    action: &Value,
    manifest: &Value,
    config: &Value,
    dir: &FsPath,
) -> Result<Command> {
    let name = action["program"]
        .as_str()
        .or_else(|| manifest["entry"].as_str())
        .ok_or_else(|| bad("action program is required"))?;
    let name = expand(name, config)?;
    let mut command = if name.contains('/') || name.contains('\\') || name.starts_with('.') {
        let program = resolve(dir, &name)?;
        if !program.is_file() {
            return Err(notfound(format!("program not found: {name}")));
        }
        Command::new(program)
    } else {
        // A module may intentionally invoke a small OS utility (for example
        // `echo` or `cmd.exe`) without a shell interpolation layer.
        Command::new(name)
    };
    if let Some(args) = action["args"].as_array() {
        if args.len() > 256 {
            return Err(bad("too many action arguments"));
        }
        for arg in args {
            command.arg(expand(
                arg.as_str()
                    .ok_or_else(|| bad("action arguments must be strings"))?,
                config,
            )?);
        }
    }
    if let Some(options) = action["arg_options"].as_array() {
        for option in options {
            let key = option["key"]
                .as_str()
                .ok_or_else(|| bad("argument option key is required"))?;
            if !config[key].as_bool().unwrap_or(false) {
                continue;
            }
            if let Some(flag) = option["flag"].as_str() {
                command.arg(expand(flag, config)?);
            }
            if let Some(args) = option["args"].as_array() {
                for arg in args {
                    command.arg(expand(
                        arg.as_str()
                            .ok_or_else(|| bad("option arguments must be strings"))?,
                        config,
                    )?);
                }
            }
        }
    }
    if let Some(env) = action["env"].as_object() {
        for (key, value) in env {
            if key.is_empty() || key.contains(['=', '\0']) {
                return Err(bad("invalid environment key"));
            }
            command.env(
                key,
                expand(
                    value
                        .as_str()
                        .ok_or_else(|| bad("environment values must be strings"))?,
                    config,
                )?,
            );
        }
    }
    Ok(command)
}

async fn download_binary(
    state: &ModulesState,
    dir: &FsPath,
    spec: &Value,
    config: &Value,
) -> Result<()> {
    let url = expand(
        spec["url"]
            .as_str()
            .ok_or_else(|| bad("download URL is required"))?,
        config,
    )?;
    let parsed = reqwest::Url::parse(&url).map_err(|_| bad("invalid download URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(bad("download URL must use HTTP or HTTPS"));
    }
    let name = expand(
        spec["file"]
            .as_str()
            .or_else(|| spec["path"].as_str())
            .ok_or_else(|| bad("download file is required"))?,
        config,
    )?;
    let target = resolve(dir, &name)?;
    if target.is_file() && !spec["refresh"].as_bool().unwrap_or(false) {
        return Ok(());
    }
    let parent = target
        .parent()
        .ok_or_else(|| bad("invalid download destination"))?;
    fs::create_dir_all(parent).await?;
    let target = resolve(dir, &name)?;
    let stage = TempFile(parent.join(format!(".download-{}", crate::random_id())));
    let mut response = state
        .client
        .get(parsed)
        .send()
        .await
        .map_err(|e| bad(format!("download failed: {e}")))?
        .error_for_status()
        .map_err(|e| bad(format!("download failed: {e}")))?;
    let limit = spec["max_bytes"]
        .as_u64()
        .unwrap_or(256 * 1024 * 1024)
        .min(MAX_ARCHIVE_BYTES);
    if response.content_length().is_some_and(|size| size > limit) {
        return Err(bad("download exceeds size limit"));
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&stage.0)
        .await?;
    let mut total = 0u64;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| bad(format!("download failed: {e}")))?
    {
        total = total.saturating_add(chunk.len() as u64);
        if total > limit {
            return Err(bad("download exceeds size limit"));
        }
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    drop(file);
    replace_file(&stage.0, &target).await?;
    #[cfg(unix)]
    if spec["executable"].as_bool().unwrap_or(true) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).await?;
    }
    Ok(())
}

async fn read_action_output(
    mut stream: impl AsyncRead + Unpin,
    log: SharedLog,
    stderr: bool,
) -> String {
    let mut collected = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(size) = stream.read(&mut chunk).await {
        if size == 0 {
            break;
        }
        let keep = size.min((1024 * 1024usize).saturating_sub(collected.len()));
        collected.extend_from_slice(&chunk[..keep]);
        push_output(&log, &chunk[..size], stderr).await;
    }
    String::from_utf8_lossy(&collected).into_owned()
}

async fn run_foreground(
    mut command: Command,
    dir: PathBuf,
    log: SharedLog,
    timeout: u64,
) -> Result<Value> {
    command
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    #[cfg(unix)]
    command.process_group(0);
    let mut process = ModuleProcess::new(command.spawn()?).await?;
    let stdout = tokio::spawn(read_action_output(
        process.child.stdout.take().unwrap(),
        log.clone(),
        false,
    ));
    let stderr = tokio::spawn(read_action_output(
        process.child.stderr.take().unwrap(),
        log,
        true,
    ));
    let status = tokio::time::timeout(
        Duration::from_secs(timeout.clamp(1, 300)),
        process.child.wait(),
    )
    .await;
    let code = match status {
        Ok(Ok(status)) => status.code(),
        Ok(Err(error)) => {
            stdout.abort();
            stderr.abort();
            return Err(error.into());
        }
        Err(_) => {
            stdout.abort();
            stderr.abort();
            finish_process(process).await;
            return Err(bad("module action timed out"));
        }
    };
    // Finish descendants that inherited the pipes before joining the readers.
    finish_process(process).await;
    let stdout = tokio::time::timeout(Duration::from_secs(2), stdout)
        .await
        .ok()
        .and_then(|v| v.ok())
        .unwrap_or_default();
    let stderr = tokio::time::timeout(Duration::from_secs(2), stderr)
        .await
        .ok()
        .and_then(|v| v.ok())
        .unwrap_or_default();
    Ok(json!({"status":"ok","stdout":stdout,"stderr":stderr,"code":code}))
}
async fn capture_logs(output: SharedLog, mut stream: impl AsyncRead + Unpin, stderr: bool) {
    let mut chunk = [0u8; 4096];
    let mut pending = Vec::with_capacity(MAX_LOG_LINE);
    while let Ok(n) = stream.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        for &byte in &chunk[..n] {
            if byte == b'\n' {
                push_output(&output, &pending, stderr).await;
                pending.clear();
            } else if pending.len() >= MAX_LOG_LINE {
                // A long line may hit the cap in the middle of a Vietnamese
                // character. Preserve that incomplete suffix for the next chunk.
                let boundary = match std::str::from_utf8(&pending) {
                    Err(error) if error.error_len().is_none() => error.valid_up_to(),
                    _ => pending.len(),
                };
                if boundary > 0 {
                    push_output(&output, &pending[..boundary], stderr).await;
                    pending.drain(..boundary);
                }
            }
            if byte != b'\n' && byte != b'\r' {
                pending.push(byte);
            }
        }
    }
    if !pending.is_empty() {
        push_output(&output, &pending, stderr).await;
    }
}
async fn push_output(output: &SharedLog, bytes: &[u8], stderr: bool) {
    let text = String::from_utf8_lossy(bytes);
    let mut output = output.write().await;
    if stderr {
        output.push(&format!("[stderr] {text}"));
    } else {
        output.push(&text);
    }
}

struct TempFile(PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
async fn read_limited(path: &FsPath, limit: u64, label: &str) -> Result<Vec<u8>> {
    if !fs::metadata(path).await?.is_file() {
        return Err(bad(format!("{label} must be a regular file")));
    }
    let file = fs::File::open(path).await?;
    let metadata = file.metadata().await?;
    if !metadata.is_file() {
        return Err(bad(format!("{label} must be a regular file")));
    }
    if metadata.len() > limit {
        return Err(bad(format!("{label} too large")));
    }
    let mut bytes = Vec::with_capacity((metadata.len().min(limit)) as usize);
    file.take(limit + 1).read_to_end(&mut bytes).await?;
    if bytes.len() as u64 > limit {
        return Err(bad(format!("{label} too large")));
    }
    Ok(bytes)
}

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(qemu::router())
        .merge(store::router())
        .route("/api/modules/list", get(list))
        .route("/api/modules/detail", get(detail))
        .route(
            "/api/modules/import",
            post(import_zip).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/modules/update",
            post(update_zip).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/modules/run", post(run))
        .route("/api/modules/stop", post(stop))
        .route("/api/modules/restart", post(restart))
        .route("/api/modules/delete", post(delete_module))
        .route("/api/modules/logs", get(logs))
        .route("/api/modules/shell_exec", post(shell_exec))
        .route("/api/modules/config", post(config_set))
        .route("/api/modules/action", post(action))
        .route("/api/modules/lua/call", post(lua_call))
        .route("/api/modules/lua/main", post(lua_main))
        .route(
            "/api/modules/upload_data",
            post(upload_data).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/modules/gui_fragment", get(gui_fragment))
        .route("/app_modules/{id}/gui_frame", get(gui_frame))
        .route("/module_store/{id}/gui_frame", get(gui_frame))
        .route("/api/modules/files/list", post(file_list))
        .route("/api/modules/files/read", post(file_read))
        .route(
            "/api/modules/files/write",
            // JSON escaping can expand an 8 MiB text file to six times its size.
            post(file_write).layer(DefaultBodyLimit::max(
                6 * MAX_EDIT_BYTES as usize + 64 * 1024,
            )),
        )
        .route("/api/modules/files/mkdir", post(file_mkdir))
        .route("/api/modules/files/delete", post(file_delete))
        .route("/api/modules/files/copy", post(file_copy))
        .route("/api/modules/files/rename", post(file_rename))
        .route(
            "/api/modules/files/upload",
            post(file_upload).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/modules/files/download", get(file_download))
}
async fn list(State(s): State<AppState>) -> Result<Json<Value>> {
    fs::create_dir_all(&s.modules.root).await?;
    let mut entries = fs::read_dir(&s.modules.root).await?;
    let mut items = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        let id = entry.file_name().to_string_lossy().into_owned();
        if validate_id(&id).is_err() || !entry.file_type().await?.is_dir() {
            continue;
        }
        let Ok(m) = s.modules.manifest(&id).await else {
            continue;
        };
        items.push(json!({"id":id,"name":m["name"].as_str().unwrap_or(&id),"version":m["version"].as_str().unwrap_or("0.0.0"),"entry":m["entry"].as_str().unwrap_or(""),"running":s.modules.is_running(&id).await}));
    }
    items.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    Ok(Json(json!({"modules":items})))
}
async fn detail(
    State(s): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let id = query_id(&q)?;
    let manifest = s.modules.manifest(id).await?;
    let (gui_available, gui_error) = match gui_available(&s.modules, id, &manifest).await {
        Ok(available) => (available, None),
        Err(error) => (false, Some(error.1)),
    };
    Ok(Json(
        json!({"id":id,"manifest":manifest,"running":s.modules.is_running(id).await,"config":s.modules.config(id).await?,"platform":platform(),"gui_available":gui_available,"gui_error":gui_error}),
    ))
}
async fn run(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let id = id(&v)?;
    let _op = s.modules.operation(id)?;
    Ok(Json(s.modules.start(id).await?))
}
async fn stop(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let id = id(&v)?;
    let _op = s.modules.operation(id)?;
    s.modules.stop(id).await?;
    Ok(Json(json!({"status":"ok"})))
}
async fn restart(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let id = id(&v)?;
    let _op = s.modules.operation(id)?;
    s.modules.stop(id).await?;
    Ok(Json(s.modules.start(id).await?))
}
async fn delete_module(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let id = id(&v)?;
    let operation = s.modules.operation(id)?;
    s.modules.stop(id).await?;
    let dir = s.modules.dir(id)?;
    let modules = s.modules.clone();
    let key = module_key(id, cfg!(windows));
    tokio::task::spawn_blocking(move || {
        let _operation = operation;
        std::fs::remove_dir_all(dir)?;
        modules.logs.blocking_write().remove(&key);
        Ok::<_, std::io::Error>(())
    })
    .await
    .map_err(|e| bad(e.to_string()))??;
    Ok(Json(json!({"status":"ok"})))
}
async fn logs(
    State(s): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let id = query_id(&q)?;
    s.modules.manifest(id).await?;
    let output = s
        .modules
        .logs
        .read()
        .await
        .get(&module_key(id, cfg!(windows)))
        .cloned();
    let lines: Vec<_> = if let Some(output) = output {
        let output = output.read().await;
        output
            .lines
            .iter()
            .skip(output.lines.len().saturating_sub(200))
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    Ok(Json(json!({"lines":lines})))
}
async fn shell_exec(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let id = id(&v)?;
    let cmd = v["cmd"].as_str().unwrap_or("").trim();
    if cmd.is_empty() {
        return Err(bad("cmd required"));
    }
    if !s.modules.is_running(id).await {
        return Err(bad("module is stopped"));
    }
    let output = s
        .modules
        .logs
        .read()
        .await
        .get(&module_key(id, cfg!(windows)))
        .cloned();
    let mut out =
        crate::common::process::execute_command(cmd, &s.modules.dir(id)?, Duration::from_secs(30))
            .await?;
    // This buffer belongs to the run that accepted the command. A concurrent
    // restart/delete must never put its late output into a different run.
    if let Some(output) = output {
        let mut output = output.write().await;
        output.push(&format!("$ {cmd}"));
        for name in ["stdout", "stderr"] {
            if let Some(text) = out[name].as_str() {
                for line in text.lines() {
                    output.push(line);
                }
            }
        }
    }
    out["status"] = json!("ok");
    Ok(Json(out))
}
async fn config_set(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let id = id(&v)?;
    let _op = s.modules.operation(id)?;
    s.modules.manifest(id).await?;
    let values = v["values"]
        .as_object()
        .or_else(|| v["config"].as_object())
        .ok_or_else(|| bad("values must be object"))?;
    let mut config = s.modules.config(id).await?;
    config
        .as_object_mut()
        .ok_or_else(|| bad("config must be object"))?
        .extend(values.clone());
    s.modules.save_config(id, &config).await?;
    Ok(Json(json!({"status":"ok","config":config})))
}
async fn action(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let id = id(&v)?;
    let _op = s.modules.operation(id)?;
    let action_id = v["action_id"].as_str().unwrap_or("");
    let m = s.modules.manifest(id).await?;
    let action = m["ui"]["actions"]
        .as_array()
        .and_then(|a| a.iter().find(|x| x["id"].as_str() == Some(action_id)))
        .ok_or_else(|| notfound("action not found"))?;
    let mut config = s.modules.config(id).await?;
    if let Some(values) = v["values"].as_object().or_else(|| v["config"].as_object()) {
        config
            .as_object_mut()
            .ok_or_else(|| bad("config must be object"))?
            .extend(values.clone());
        s.modules.save_config(id, &config).await?;
    }
    if m["runtime"].as_str() == Some("builtin:qemu") && action["kind"].as_str() == Some("qemu") {
        return Ok(Json(qemu::action(&s.modules, id, action, &config).await?));
    }
    if let Some(download) = action["download"].as_object() {
        download_binary(
            &s.modules,
            &s.modules.dir(id)?,
            &Value::Object(download.clone()),
            &config,
        )
        .await?;
    }
    let dir = s.modules.dir(id)?;
    let program = action["program"]
        .as_str()
        .or_else(|| action["entry"].as_str());
    if program.is_none() {
        return Err(bad("action program is required"));
    }
    let command = action_command(action, &m, &config, &dir)?;
    let log = s.modules.action_log(id).await?;
    if action["background"].as_bool().unwrap_or(false) {
        s.modules
            .spawn_background_action(id, command, dir, log)
            .await?;
        Ok(Json(json!({"status":"started"})))
    } else {
        Ok(Json(
            run_foreground(command, dir, log, action["timeout"].as_u64().unwrap_or(300)).await?,
        ))
    }
}

async fn lua_main(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let id = id(&v)?;
    let _op = s.modules.operation(id)?;
    let m = s.modules.manifest(id).await?;
    if m["runtime"].as_str() != Some("builtin:lua") {
        return Err(bad("module is not a Lua module"));
    }
    let dir = s.modules.dir(id)?;
    let entry = m["entry"].as_str().unwrap_or("main.lua");
    let path = resolve(&dir, entry)?;
    let source = fs::read_to_string(&path).await
        .map_err(|e| bad(format!("cannot read module entry: {e}")))?;
    let args_json = serde_json::to_string(&v.get("args").unwrap_or(&Value::Null))
        .unwrap_or("{}".to_string());
    let result = crate::modules::lua::run_lua_main(&source, &args_json)
        .map_err(|e| bad(format!("Lua execution error: {e}")))?;
    let result_value: Value = serde_json::from_str(&result).unwrap_or(Value::Null);
    Ok(Json(json!({"status":"ok","result":result_value})))
}

async fn lua_call(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let id = id(&v)?;
    let _op = s.modules.operation(id)?;
    let m = s.modules.manifest(id).await?;
    if m["runtime"].as_str() != Some("builtin:lua") {
        return Err(bad("module is not a Lua module"));
    }
    let function_name = v["function"].as_str().unwrap_or("");
    if function_name.is_empty() {
        return Err(bad("function name is required"));
    }
    let dir = s.modules.dir(id)?;
    let entry = m["entry"].as_str().unwrap_or("main.lua");
    let path = resolve(&dir, entry)?;
    let source = fs::read_to_string(&path).await
        .map_err(|e| bad(format!("cannot read module entry: {e}")))?;
    let args_json = serde_json::to_string(&v.get("args").unwrap_or(&Value::Null))
        .unwrap_or("{}".to_string());
    let result = crate::modules::lua::run_lua_function(&source, function_name, &args_json)
        .map_err(|e| bad(format!("Lua execution error: {e}")))?;
    let result_value: Value = serde_json::from_str(&result).unwrap_or(Value::Null);
    Ok(Json(json!({"status":"ok","function":function_name,"result":result_value})))
}

struct Uploaded {
    id: String,
    path: String,
    field: String,
    filename: String,
    tempfile: TempFile,
}
async fn read_upload(root: &FsPath, mut multipart: Multipart, limit: u64) -> Result<Uploaded> {
    let runtime = root.join(".runtime");
    fs::create_dir_all(&runtime).await?;
    let temp = TempFile(runtime.join(format!("module-upload-{}", crate::random_id())));
    let mut out = Uploaded {
        id: String::new(),
        path: String::new(),
        field: String::new(),
        filename: String::new(),
        tempfile: temp,
    };
    let mut seen = false;
    let mut field_count = 0;
    let mut field_bytes = 0;
    while let Some(mut f) = multipart
        .next_field()
        .await
        .map_err(|e| bad(e.to_string()))?
    {
        field_count += 1;
        if field_count > 16 {
            return Err(bad("too many multipart fields"));
        }
        let name = f.name().unwrap_or("").to_owned();
        if name == "file" {
            if seen {
                return Err(bad("only one file is supported"));
            }
            seen = true;
            out.filename = filename(f.file_name().unwrap_or("upload.bin"))?;
            let mut file = fs::File::create(&out.tempfile.0).await?;
            let mut total = 0u64;
            while let Some(chunk) = f.chunk().await.map_err(|e| bad(e.to_string()))? {
                total += chunk.len() as u64;
                if total > limit {
                    return Err(bad("uploaded file is too large"));
                }
                file.write_all(&chunk).await?;
            }
            file.flush().await?;
        } else {
            let mut bytes = Vec::new();
            while let Some(chunk) = f.chunk().await.map_err(|e| bad(e.to_string()))? {
                if bytes.len() + chunk.len() > 16 * 1024 {
                    return Err(bad("multipart field too large"));
                }
                field_bytes += chunk.len();
                if field_bytes > 64 * 1024 {
                    return Err(bad("multipart fields are too large"));
                }
                bytes.extend_from_slice(&chunk);
            }
            let text = String::from_utf8(bytes).map_err(|_| bad("invalid form field"))?;
            match name.as_str() {
                "id" => out.id = text,
                "path" => out.path = text,
                "field" => out.field = text,
                _ => {}
            }
        }
    }
    if !seen {
        return Err(bad("No file"));
    }
    Ok(out)
}
async fn upload_data(State(s): State<AppState>, mp: Multipart) -> Result<Json<Value>> {
    let upload = read_upload(&s.root, mp, MAX_ARCHIVE_BYTES).await?;
    if upload.field.is_empty() {
        return Err(bad("field is required"));
    }
    s.modules.manifest(&upload.id).await?;
    let _op = s.modules.operation(&upload.id)?;
    let dir = s.modules.dir(&upload.id)?;
    let destination = resolve(&dir, &format!("data/{}", upload.filename))?;
    fs::create_dir_all(destination.parent().unwrap()).await?;
    replace_file(&upload.tempfile.0, &destination).await?;
    let mut config = s.modules.config(&upload.id).await?;
    config[&upload.field] = json!(destination.to_string_lossy());
    s.modules.save_config(&upload.id, &config).await?;
    Ok(Json(
        json!({"status":"ok","path":destination.to_string_lossy()}),
    ))
}

struct StagedModule {
    id: String,
    directory: PathBuf,
}
impl Drop for StagedModule {
    fn drop(&mut self) {
        let directory = self.directory.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn_blocking(move || {
                let _ = std::fs::remove_dir_all(directory);
            });
        } else {
            let _ = std::fs::remove_dir_all(directory);
        }
    }
}
fn stage_module(root: &FsPath, archive: &FsPath) -> Result<StagedModule> {
    let mut zip =
        zip::ZipArchive::new(std::fs::File::open(archive)?).map_err(|e| bad(e.to_string()))?;
    if zip.len() > 10_000 {
        return Err(bad("too many archive entries"));
    }
    let mut candidates = Vec::new();
    let mut archive_paths = HashSet::new();
    let mut total = 0u64;
    for i in 0..zip.len() {
        let entry = zip.by_index(i).map_err(|e| bad(e.to_string()))?;
        total = total.saturating_add(entry.size());
        if total > MAX_ARCHIVE_BYTES {
            return Err(bad("extracted module is too large"));
        }
        let path = entry
            .enclosed_name()
            .ok_or_else(|| bad("invalid archive path"))?;
        // Reject parent components before stripping a wrapper directory: an
        // otherwise enclosed `wrapper/../outside` would escape the stage.
        if path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
        {
            return Err(bad("invalid archive path"));
        }
        let portable_path = path
            .components()
            .map(|component| component.as_os_str().to_string_lossy().to_lowercase())
            .collect::<Vec<_>>()
            .join("/");
        if path
            .components()
            .any(|component| !portable_component(&component.as_os_str().to_string_lossy()))
        {
            return Err(bad("archive contains a non-portable filename"));
        }
        if !archive_paths.insert(portable_path) {
            return Err(bad("duplicate or case-conflicting archive paths"));
        }
        if entry.name().contains('\\') || (cfg!(windows) && entry.name().contains(':')) {
            return Err(bad("invalid archive path"));
        }
        if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            return Err(bad("module archives cannot contain symbolic links"));
        }
        if path.file_name() == Some(std::ffi::OsStr::new("manifest.json"))
            && path.components().count() <= 2
        {
            candidates.push(path.to_owned());
        }
    }
    candidates.sort_by_key(|path| path.components().count());
    let manifest_path = candidates
        .first()
        .ok_or_else(|| bad("manifest.json is required at root or first level"))?;
    if candidates
        .get(1)
        .is_some_and(|path| path.components().count() == manifest_path.components().count())
    {
        return Err(bad("archive contains multiple module roots"));
    }
    let prefix = manifest_path.parent().unwrap_or(FsPath::new(""));
    let m: Value = {
        let mut entry = zip
            .by_name(
                manifest_path
                    .to_str()
                    .ok_or_else(|| bad("invalid manifest path"))?,
            )
            .map_err(|e| bad(e.to_string()))?;
        if entry.size() > 1024 * 1024 {
            return Err(bad("manifest too large"));
        }
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        (&mut entry).take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > 1024 * 1024 {
            return Err(bad("manifest too large"));
        }
        serde_json::from_slice(&bytes)?
    };
    let id = m["id"]
        .as_str()
        .or_else(|| m["name"].as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase()
        .replace(' ', "_");
    validate_id(&id)?;
    let stage = StagedModule {
        id,
        directory: root.join(format!(".import-{}", crate::random_id())),
    };
    std::fs::create_dir_all(&stage.directory)?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| bad(e.to_string()))?;
        let enclosed = entry
            .enclosed_name()
            .ok_or_else(|| bad("invalid archive path"))?;
        let Ok(rel) = enclosed.strip_prefix(prefix) else {
            continue;
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let target = stage.directory.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        std::fs::create_dir_all(target.parent().unwrap())?;
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)?;
        let expected_size = entry.size();
        let n = std::io::copy(
            &mut (&mut entry).take(expected_size.saturating_add(1)),
            &mut out,
        )?;
        if n != expected_size {
            return Err(bad("invalid ZIP member size"));
        }
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode & 0o777))?;
        }
    }
    if let Some(entry) = m.get("entry") {
        let entry = entry
            .as_str()
            .ok_or_else(|| bad("manifest entry must be a string"))?;
        let entry = resolve(&stage.directory, entry)?;
        if !entry.is_file() {
            return Err(bad("entry file not found"));
        }
    }
    Ok(stage)
}
/// Merge old files into a validated package without changing the live module.
/// Hard links avoid duplicating large user files; package-owned files replace
/// matching old files except for configuration and the persistent data tree.
fn preserve_installed(existing: &FsPath, staged: &FsPath) -> Result<()> {
    let mut pending = vec![(existing.to_owned(), staged.to_owned(), false, 0usize)];
    let mut directory_permissions = vec![(
        staged.to_owned(),
        std::fs::metadata(existing)?.permissions(),
    )];
    let mut entries = 0usize;
    let mut copied = 0u64;
    while let Some((source, destination, protected, depth)) = pending.pop() {
        if depth > 128 {
            return Err(bad("installed module directory nesting is too deep"));
        }
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            entries += 1;
            if entries > MAX_PRESERVED_FILES {
                return Err(bad("installed module has too many files to update safely"));
            }
            let name = entry.file_name();
            let source = entry.path();
            let destination = destination.join(&name);
            let metadata = std::fs::symlink_metadata(&source)?;
            if metadata.file_type().is_symlink() || !(metadata.is_file() || metadata.is_dir()) {
                return Err(bad(
                    "installed module contains a link or special file; update cancelled",
                ));
            }
            let protected = protected || (depth == 0 && protected_root_name(&name, cfg!(windows)));
            let target = match std::fs::symlink_metadata(&destination) {
                Ok(metadata) => Some(metadata),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.into()),
            };
            if target
                .as_ref()
                .is_some_and(|target| target.is_dir() != metadata.is_dir())
            {
                return Err(conflict(
                    "package file conflicts with an installed directory; update cancelled",
                ));
            }
            if metadata.is_dir() {
                if target.is_none() {
                    std::fs::create_dir(&destination)?;
                }
                directory_permissions.push((destination.clone(), metadata.permissions()));
                pending.push((source, destination, protected, depth + 1));
            } else if target.is_none() || protected {
                if target.is_some() {
                    std::fs::remove_file(&destination)?;
                }
                if std::fs::hard_link(&source, &destination).is_err() {
                    copied = copied.saturating_add(metadata.len());
                    if copied > MAX_ARCHIVE_BYTES {
                        return Err(bad(
                            "preserving module data would require copying more than 1 GiB",
                        ));
                    }
                    std::fs::copy(&source, &destination)?;
                }
            }
        }
    }
    // Apply restrictive modes only after merging, so private data directories
    // retain their access permissions without preventing staging writes.
    for (directory, permissions) in directory_permissions.into_iter().rev() {
        std::fs::set_permissions(directory, permissions)?;
    }
    Ok(())
}

fn ensure_module_capacity(root: &FsPath) -> Result<()> {
    let mut count = 0;
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if validate_id(&entry.file_name().to_string_lossy()).is_ok() && entry.file_type()?.is_dir()
        {
            count += 1;
            if count >= MAX_MODULES {
                return Err(conflict("Maximum of 64 installed modules reached"));
            }
        }
    }
    Ok(())
}

fn swap_staged(
    staged: &FsPath,
    destination: &FsPath,
    backup: &FsPath,
    existed: bool,
) -> Result<()> {
    if existed {
        std::fs::rename(destination, backup)?;
    }
    if let Err(error) = std::fs::rename(staged, destination) {
        if existed && let Err(restore) = std::fs::rename(backup, destination) {
            // Keep the backup for recovery if the filesystem refuses rollback.
            return Err(ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!(
                    "Update failed ({error}); rollback failed ({restore}); previous module retained at {}",
                    backup.display()
                ),
            ));
        }
        return Err(error.into());
    }
    if existed {
        let _ = std::fs::remove_dir_all(backup);
    }
    Ok(())
}

fn install_staged(root: &FsPath, stage: &StagedModule, expected: Option<&str>) -> Result<bool> {
    if let Some(expected) = expected {
        validate_id(expected)?;
        if stage.id != expected {
            return Err(bad("ZIP manifest id must match the module being updated"));
        }
    }
    let destination = root.join(&stage.id);
    let existed = match std::fs::symlink_metadata(&destination) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => true,
        Ok(_) => return Err(bad("module destination must be a directory, not a link")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    if expected.is_some() && !existed {
        return Err(notfound("module to update is not installed"));
    }
    if existed {
        preserve_installed(&destination, &stage.directory)?;
    } else {
        ensure_module_capacity(root)?;
    }
    let backup = root.join(format!(".previous-{}", crate::random_id()));
    swap_staged(&stage.directory, &destination, &backup, existed)?;
    Ok(existed)
}

async fn package_upload(s: &AppState, mp: Multipart) -> Result<Uploaded> {
    tokio::time::timeout(
        Duration::from_secs(600),
        read_upload(&s.root, mp, MAX_PACKAGE_BYTES),
    )
    .await
    .map_err(|_| bad("module upload timed out"))?
}

async fn apply_zip(
    s: &AppState,
    upload: Uploaded,
    expected: Option<String>,
    slot: OwnedSemaphorePermit,
) -> Result<Json<Value>> {
    fs::create_dir_all(&s.modules.root).await?;
    let root = s.modules.root.clone();
    // The task owns the upload and permit even if its HTTP request disconnects.
    let (stage, upload, slot) = tokio::task::spawn_blocking(move || {
        let stage = stage_module(&root, &upload.tempfile.0)?;
        Ok::<_, ApiError>((stage, upload, slot))
    })
    .await
    .map_err(|e| bad(e.to_string()))??;
    if expected
        .as_ref()
        .is_some_and(|expected| *expected != stage.id)
    {
        return Err(bad("ZIP manifest id must match the module being updated"));
    }
    let operation = s.modules.operation(&stage.id)?;
    if s.modules.is_running(&stage.id).await {
        return Err(conflict("Module is running; stop it before updating"));
    }
    let root = s.modules.root.clone();
    let value = tokio::task::spawn_blocking(move || {
        // Hold locks through commit and rollback, including cancelled requests.
        let (_operation, _slot, _upload) = (operation, slot, upload);
        let updated = install_staged(&root, &stage, expected.as_deref())?;
        Ok::<_, ApiError>(json!({"status":"ok","module_id":stage.id,"updated":updated}))
    })
    .await
    .map_err(|e| bad(e.to_string()))??;
    Ok(Json(value))
}

async fn update_zip(State(s): State<AppState>, mp: Multipart) -> Result<Json<Value>> {
    let slot = s.modules.package_slot()?;
    let upload = package_upload(&s, mp).await?;
    validate_id(&upload.id)?;
    if !upload.filename.to_ascii_lowercase().ends_with(".zip") {
        return Err(bad("Module updates require a .zip file"));
    }
    let expected = upload.id.clone();
    apply_zip(&s, upload, Some(expected), slot).await
}

async fn import_zip(State(s): State<AppState>, mp: Multipart) -> Result<Json<Value>> {
    let slot = s.modules.package_slot()?;
    let upload = package_upload(&s, mp).await?;
    let filename = upload.filename.to_ascii_lowercase();
    if filename.ends_with(".json") {
        let bytes = read_limited(&upload.tempfile.0, 1024 * 1024, "manifest").await?;
        let manifest: Value = serde_json::from_slice(&bytes)?;
        if !manifest.is_object() {
            return Err(bad("manifest must be a JSON object"));
        }
        let id = manifest["id"]
            .as_str()
            .or_else(|| manifest["name"].as_str())
            .unwrap_or("")
            .trim()
            .to_lowercase()
            .replace(' ', "_");
        validate_id(&id)?;
        fs::create_dir_all(&s.modules.root).await?;
        let _op = s.modules.operation(&id)?;
        if s.modules.is_running(&id).await {
            return Err(conflict("Module is running; stop it before updating"));
        }
        let destination = s.modules.root.join(&id);
        let mut updated = true;
        match fs::symlink_metadata(&destination).await {
            Ok(_) => {
                s.modules.dir(&id)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let root = s.modules.root.clone();
                tokio::task::spawn_blocking(move || ensure_module_capacity(&root))
                    .await
                    .map_err(|e| bad(e.to_string()))??;
                fs::create_dir(&destination).await?;
                updated = false;
            }
            Err(error) => return Err(error.into()),
        }
        let directory = s.modules.dir(&id)?;
        let temporary = directory.join(format!(".manifest-{}.tmp", crate::random_id()));
        let _guard = TempFile(temporary.clone());
        fs::write(&temporary, bytes).await?;
        replace_file(&temporary, &resolve(&directory, "manifest.json")?).await?;
        return Ok(Json(
            json!({"status":"ok","module_id":id,"updated":updated}),
        ));
    }
    if !filename.ends_with(".zip") {
        return Err(bad("Only .json or .zip supported"));
    }
    apply_zip(&s, upload, None, slot).await
}

async fn file_list(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let dir = s.modules.dir(id(&v)?)?;
    let path = resolve(&dir, v["path"].as_str().unwrap_or(""))?;
    let mut entries = fs::read_dir(&path).await?;
    let mut items = Vec::new();
    while let Some(e) = entries.next_entry().await? {
        let Ok(md) = e.metadata().await else {
            continue;
        };
        items.push(json!({"name":e.file_name().to_string_lossy(),"is_dir":md.is_dir(),"size":if md.is_dir(){0}else{md.len()},"mtime":md.modified().ok().and_then(|x|x.duration_since(std::time::UNIX_EPOCH).ok()).map(|x|x.as_secs_f64()).unwrap_or(0.0)}));
    }
    items.sort_by(|a, b| {
        b["is_dir"]
            .as_bool()
            .cmp(&a["is_dir"].as_bool())
            .then_with(|| {
                a["name"]
                    .as_str()
                    .unwrap_or("")
                    .to_lowercase()
                    .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
            })
    });
    Ok(Json(
        json!({"path":relative_path(&dir,&path),"items":items}),
    ))
}
async fn file_read(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let dir = s.modules.dir(id(&v)?)?;
    let path = resolve(&dir, v["path"].as_str().unwrap_or(""))?;
    let bytes = read_limited(
        &path,
        MAX_EDIT_BYTES,
        "text editor file (use download for larger files)",
    )
    .await?;
    Ok(Json(json!({"content":String::from_utf8_lossy(&bytes)})))
}
async fn file_write(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let _op = s.modules.operation(id(&v)?)?;
    let dir = s.modules.dir(id(&v)?)?;
    let path = resolve(&dir, v["path"].as_str().unwrap_or(""))?;
    non_root(&dir, &path)?;
    let content = v["content"]
        .as_str()
        .ok_or_else(|| bad("content must be text"))?;
    if content.len() as u64 > MAX_EDIT_BYTES {
        return Err(bad("file too large for text editor"));
    }
    fs::create_dir_all(path.parent().unwrap()).await?;
    let tmp = TempFile(
        path.parent()
            .unwrap()
            .join(format!(".edit-{}", crate::random_id())),
    );
    fs::write(&tmp.0, content).await?;
    replace_file(&tmp.0, &path).await?;
    Ok(Json(json!({"status":"ok"})))
}
async fn file_mkdir(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let _op = s.modules.operation(id(&v)?)?;
    let dir = s.modules.dir(id(&v)?)?;
    let base = resolve(&dir, v["path"].as_str().unwrap_or(""))?;
    let n = v["name"].as_str().unwrap_or("");
    if filename(n)? != n {
        return Err(bad("invalid folder name"));
    }
    fs::create_dir(base.join(n)).await?;
    Ok(Json(json!({"status":"ok"})))
}
async fn file_delete(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let operation = s.modules.operation(id(&v)?)?;
    let dir = s.modules.dir(id(&v)?)?;
    let paths = v["paths"]
        .as_array()
        .ok_or_else(|| bad("paths must be array"))?;
    let mut checked = Vec::new();
    for rel in paths {
        let path = resolve(
            &dir,
            rel.as_str().ok_or_else(|| bad("path must be string"))?,
        )?;
        non_root(&dir, &path)?;
        checked.push(path);
    }
    tokio::task::spawn_blocking(move || {
        let _operation = operation;
        for path in checked {
            let md = std::fs::symlink_metadata(&path)?;
            if md.is_dir() {
                std::fs::remove_dir_all(path)?;
            } else {
                std::fs::remove_file(path)?;
            }
        }
        Ok::<_, ApiError>(())
    })
    .await
    .map_err(|e| bad(e.to_string()))??;
    Ok(Json(json!({"status":"ok"})))
}
async fn file_copy(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let operation = s.modules.operation(id(&v)?)?;
    let dir = s.modules.dir(id(&v)?)?;
    let dest = resolve(&dir, v["dest"].as_str().unwrap_or(""))?;
    fs::create_dir_all(&dest).await?;
    let mut copies = Vec::new();
    for rel in v["sources"]
        .as_array()
        .ok_or_else(|| bad("sources must be array"))?
    {
        let src = resolve(
            &dir,
            rel.as_str().ok_or_else(|| bad("source must be string"))?,
        )?;
        non_root(&dir, &src)?;
        let out = resolve(
            &dir,
            &dest
                .join(src.file_name().unwrap())
                .strip_prefix(&dir)
                .unwrap()
                .to_string_lossy(),
        )?;
        copies.push((src, out));
    }
    tokio::task::spawn_blocking(move || {
        let _operation = operation;
        for (source, destination) in copies {
            crate::common::fs::copy_path(&source, &destination)?;
        }
        Ok::<_, ApiError>(())
    })
    .await
    .map_err(|e| bad(e.to_string()))??;
    Ok(Json(json!({"status":"ok"})))
}
async fn file_rename(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let _op = s.modules.operation(id(&v)?)?;
    let dir = s.modules.dir(id(&v)?)?;
    let path = resolve(&dir, v["path"].as_str().unwrap_or(""))?;
    non_root(&dir, &path)?;
    let name = v["new_name"].as_str().unwrap_or("");
    if filename(name)? != name {
        return Err(bad("invalid new_name"));
    }
    let out = path.parent().unwrap().join(name);
    if fs::try_exists(&out).await? {
        return Err(bad("target already exists"));
    }
    fs::rename(&path, &out).await?;
    Ok(Json(
        json!({"status":"ok","new_path":relative_path(&dir,&out)}),
    ))
}
async fn file_upload(State(s): State<AppState>, mp: Multipart) -> Result<Json<Value>> {
    let upload = read_upload(&s.root, mp, MAX_ARCHIVE_BYTES).await?;
    let _op = s.modules.operation(&upload.id)?;
    let dir = s.modules.dir(&upload.id)?;
    let base = resolve(&dir, &upload.path)?;
    fs::create_dir_all(&base).await?;
    let out = resolve(
        &dir,
        &base
            .join(&upload.filename)
            .strip_prefix(&dir)
            .unwrap()
            .to_string_lossy(),
    )?;
    replace_file(&upload.tempfile.0, &out).await?;
    Ok(Json(json!({"status":"ok"})))
}
async fn file_download(
    State(s): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response> {
    let dir = s.modules.dir(query_id(&q)?)?;
    let path = resolve(&dir, q.get("path").map(String::as_str).unwrap_or(""))?;
    crate::common::fs::stream_download(path).await
}

const EMBED_SHELL: &str = r#"
<div id="__am_embed_shell_root" style="margin-top:14px;padding-top:12px;border-top:1px solid var(--card-border,#444)">
  <div style="font-size:12px;font-weight:600;margin-bottom:6px">Shell (module)</div>
  <div style="display:flex;gap:6px;margin-bottom:6px"><input id="__am_embed_sh_in" placeholder="Lệnh…" class="am-input" style="flex:1"><button type="button" class="theme-btn" id="__am_embed_sh_go">Run</button></div>
  <pre id="__am_embed_sh_out" style="max-height:240px;overflow:auto;white-space:pre-wrap"></pre>
</div>
<script>(function(){const input=document.getElementById('__am_embed_sh_in'),out=document.getElementById('__am_embed_sh_out'),go=document.getElementById('__am_embed_sh_go');go.onclick=async()=>{if(!input.value.trim())return;out.textContent='Running…';try{let j=await moduleShell(input.value);out.textContent=j.error||((j.stdout||'')+(j.stderr?'\n[stderr]\n'+j.stderr:''))||'(empty)';if(typeof modulePrint==='function')modulePrint(out.textContent)}catch(e){out.textContent=String(e)}};input.addEventListener('keydown',e=>{if(e.key==='Enter')go.click()})})();</script>
"#;
async fn gui_available(state: &ModulesState, id: &str, manifest: &Value) -> Result<bool> {
    let gui = &manifest["gui"];
    if let Some(source) = gui["html"].as_str().or_else(|| manifest["html"].as_str()) {
        if source.len() > MAX_EDIT_BYTES as usize {
            return Err(bad("HTML GUI too large"));
        }
        return Ok(true);
    }
    let file = gui["file"].as_str();
    let html_kind = gui["kind"]
        .as_str()
        .or_else(|| gui["type"].as_str())
        .unwrap_or("")
        .eq_ignore_ascii_case("html");
    if file.is_none() && !html_kind {
        return Ok(false);
    }
    let path = resolve(&state.dir(id)?, file.unwrap_or("gui.html"))?;
    let metadata = fs::metadata(path).await?;
    if !metadata.is_file() {
        return Err(bad("HTML GUI must be a regular file"));
    }
    if metadata.len() > MAX_EDIT_BYTES {
        return Err(bad("HTML GUI too large"));
    }
    Ok(true)
}
async fn fragment(state: &ModulesState, id: &str) -> Result<String> {
    let m = state.manifest(id).await?;
    let gui = &m["gui"];
    let inline_html = gui["html"].as_str().or_else(|| m["html"].as_str());
    let file = gui["file"].as_str();
    let html_kind = gui["kind"]
        .as_str()
        .or_else(|| gui["type"].as_str())
        .unwrap_or("")
        .eq_ignore_ascii_case("html");
    if inline_html.is_none() && file.is_none() && !html_kind {
        return Err(notfound("no html gui"));
    }
    let mut html = if let Some(source) = inline_html {
        if source.len() > MAX_EDIT_BYTES as usize {
            return Err(bad("HTML GUI too large"));
        }
        source.to_owned()
    } else {
        let path = resolve(&state.dir(id)?, file.unwrap_or("gui.html"))?;
        String::from_utf8_lossy(&read_limited(&path, MAX_EDIT_BYTES, "HTML GUI").await?)
            .into_owned()
    };
    if gui["embed_shell"].as_bool().unwrap_or(false) {
        html.push_str(EMBED_SHELL);
    }
    Ok(html)
}
async fn gui_fragment(
    State(s): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    Ok(Json(
        json!({"fragment":fragment(&s.modules,query_id(&q)?).await?}),
    ))
}
async fn gui_frame(State(s): State<AppState>, Path(id): Path<String>) -> Result<Html<String>> {
    let fragment = fragment(&s.modules, &id).await?;
    let safe_id = serde_json::to_string(&id)?.replace('<', "\\u003c");
    let head = r#"<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Module GUI</title>
<script src="/static/file-picker.js"></script>
<style>body{margin:12px;font:14px system-ui;background:#0f0f0f;color:#e6e6e6}button,input,textarea,select{font:inherit;color:inherit}input,textarea,select{background:#1a1a1a;border:1px solid #444;border-radius:6px;padding:6px 8px}button{cursor:pointer;padding:6px 12px;border-radius:6px;border:1px solid #555;background:#2a2a2a}</style>
<script>window.__MODULE_ID__=__ID__;
async function moduleShell(cmd){const r=await fetch('/api/modules/shell_exec',{method:'POST',headers:{'Content-Type':'application/json'},credentials:'same-origin',body:JSON.stringify({id:__MODULE_ID__,cmd:String(cmd||'')})});let j={};try{j=await r.json()}catch(e){j={error:'bad json'}}if(window.parent&&window.parent!==window)window.parent.postMessage({type:'am-module-console-refresh',moduleId:__MODULE_ID__},location.origin);return j}
function modulePrint(line){if(window.parent&&window.parent!==window)window.parent.postMessage({type:'am-module-console-append',moduleId:__MODULE_ID__,line:String(line)},location.origin)}
function moduleGetConfig(){const out={};document.querySelectorAll('[data-module-config]').forEach(el=>{const k=el.getAttribute('data-module-config');if(!k)return;if(el.type==='checkbox')out[k]=el.checked;else if(el.type==='number')out[k]=el.value===''?'':Number(el.value);else out[k]=el.value});return out}
async function moduleSaveConfig(values){if(window.parent&&window.parent!==window&&typeof window.parent.moduleSaveConfig==='function')return window.parent.moduleSaveConfig(values||moduleGetConfig());const r=await fetch('/api/modules/config',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({id:__MODULE_ID__,values:values||moduleGetConfig()})});return r.json()}
async function moduleAction(actionId,values){const payload={id:__MODULE_ID__,action_id:String(actionId||''),values:values||moduleGetConfig()};if(window.parent&&window.parent!==window&&typeof window.parent.moduleAction==='function')return window.parent.moduleAction(payload.action_id,payload.values);const r=await fetch('/api/modules/action',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(payload)});return r.json()}
function moduleApplyConfig(cfg){cfg=cfg||{};document.querySelectorAll('[data-module-config]').forEach(el=>{const k=el.getAttribute('data-module-config');if(!k||cfg[k]===undefined)return;if(el.type==='checkbox')el.checked=!!cfg[k];else el.value=cfg[k]==null?'':String(cfg[k])})}
window.addEventListener('message',ev=>{if(ev.origin===location.origin&&ev.data&&ev.data.type==='am-module-apply-config'&&ev.data.moduleId===__MODULE_ID__)moduleApplyConfig(ev.data.config||{})});
</script></head><body>"#;
    Ok(Html(format!(
        "{}{}{}",
        head.replace("__ID__", &safe_id),
        fragment,
        "</body></html>"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    fn test_root() -> PathBuf {
        let p = std::env::temp_dir().join(format!("winmng-modules-test-{}", crate::random_id()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }
    fn package(root: &FsPath, manifest: Value, files: &[(&str, &[u8])]) -> StagedModule {
        let archive = root.join(format!("{}.zip", crate::random_id()));
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("manifest.json", options).unwrap();
        zip.write_all(manifest.to_string().as_bytes()).unwrap();
        for (name, bytes) in files {
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
        let stage = stage_module(root, &archive).unwrap();
        std::fs::remove_file(archive).unwrap();
        stage
    }
    #[test]
    fn zip_updates_replace_code_and_keep_config_data_and_unmentioned_files() {
        let root = test_root();
        let old = package(
            &root,
            json!({"id":"demo","version":"1","html":"<p>old</p>"}),
            &[("app.js", b"old"), ("retained.txt", b"keep me")],
        );
        assert!(!install_staged(&root, &old, None).unwrap());
        let dir = root.join("demo");
        let config = b"{\n  \"token\": \"local-test-only\"\n}\n";
        std::fs::write(dir.join("module_config.json"), config).unwrap();
        std::fs::create_dir_all(dir.join("data/nested")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for path in [&dir, &dir.join("data")] {
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
        }
        std::fs::write(dir.join("data/nested/user.txt"), b"user data").unwrap();
        let new = package(
            &root,
            json!({"id":"demo","version":"2","html":"<p>new</p>"}),
            &[
                ("app.js", b"new"),
                ("module_config.json", b"{}"),
                ("data/nested/user.txt", b"replace forbidden"),
                ("data/default.txt", b"new default"),
            ],
        );
        assert!(install_staged(&root, &new, Some("demo")).unwrap());
        assert_eq!(std::fs::read(dir.join("app.js")).unwrap(), b"new");
        assert_eq!(std::fs::read(dir.join("retained.txt")).unwrap(), b"keep me");
        assert_eq!(
            std::fs::read(dir.join("module_config.json")).unwrap(),
            config
        );
        assert_eq!(
            std::fs::read(dir.join("data/nested/user.txt")).unwrap(),
            b"user data"
        );
        assert_eq!(
            std::fs::read(dir.join("data/default.txt")).unwrap(),
            b"new default"
        );
        let manifest: Value =
            serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["version"], "2");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for path in [&dir, &dir.join("data")] {
                assert_eq!(
                    std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
                    0o700
                );
            }
        }
        drop((old, new));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn invalid_update_ids_and_file_directory_conflicts_leave_live_module_intact() {
        let root = test_root();
        let old = package(&root, json!({"id":"demo"}), &[("local/file.txt", b"user")]);
        install_staged(&root, &old, None).unwrap();
        let mismatch = package(&root, json!({"id":"another"}), &[]);
        assert!(install_staged(&root, &mismatch, Some("demo")).is_err());
        assert!(!root.join("another").exists());
        let conflict = package(
            &root,
            json!({"id":"demo","version":"2"}),
            &[("local", b"file")],
        );
        assert_eq!(
            install_staged(&root, &conflict, Some("demo"))
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            std::fs::read(root.join("demo/local/file.txt")).unwrap(),
            b"user"
        );
        let missing = package(&root, json!({"id":"missing"}), &[]);
        assert_eq!(
            install_staged(&root, &missing, Some("missing"))
                .unwrap_err()
                .0,
            StatusCode::NOT_FOUND
        );
        assert!(!root.join("missing").exists());
        drop((old, mismatch, conflict, missing));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn failed_directory_swap_restores_previous_module() {
        let root = test_root();
        let destination = root.join("demo");
        std::fs::create_dir(&destination).unwrap();
        std::fs::write(destination.join("important.txt"), b"preserved").unwrap();
        let backup = root.join(".previous-test");
        assert!(swap_staged(&root.join("missing-stage"), &destination, &backup, true).is_err());
        assert_eq!(
            std::fs::read(destination.join("important.txt")).unwrap(),
            b"preserved"
        );
        assert!(!backup.exists());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn package_slots_and_module_locks_release_and_do_not_block_other_modules() {
        let root = test_root();
        let state = ModulesState::new(&root);
        let first = state.operation("first").unwrap();
        assert_eq!(
            state.operation("first").unwrap_err().0,
            StatusCode::CONFLICT
        );
        let second = state.operation("second").unwrap();
        drop(first);
        state.operation("first").unwrap();
        drop(second);
        for n in 0..200 {
            state.operation(&format!("temporary-{n}")).unwrap();
        }
        assert!(state.operations.lock().unwrap().len() <= 1);
        let slot = state.package_slot().unwrap();
        assert_eq!(state.package_slot().unwrap_err().0, StatusCode::CONFLICT);
        drop(slot);
        drop(state.package_slot().unwrap());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn windows_module_aliases_share_identity_and_protected_paths() {
        assert_eq!(module_key("DEMO", true), module_key("demo", true));
        assert_ne!(module_key("DEMO", false), module_key("demo", false));
        for name in ["MODULE_CONFIG.JSON", "Data", "DATA"] {
            assert!(protected_root_name(std::ffi::OsStr::new(name), true));
            assert!(!protected_root_name(std::ffi::OsStr::new(name), false));
        }
        for name in [
            "demo.",
            "demo ",
            "CON",
            "aux.txt",
            "LPT9",
            "COM1.exe",
            "NUL",
            "x:y",
            "bad\nname",
        ] {
            assert!(!portable_component(name), "{name:?}");
        }
        for name in ["demo", "com10", "Tiếng Việt 😀.txt", "run.sh"] {
            assert!(portable_component(name), "{name:?}");
        }
    }
    #[tokio::test]
    async fn action_logs_remain_visible_and_evict_only_inactive_buffers() {
        let root = test_root();
        let state = ModulesState::new(&root);
        let active = state.action_log("active").await.unwrap();
        active.write().await.push("foreground output");
        assert!(Arc::ptr_eq(
            &active,
            &state.action_log("active").await.unwrap()
        ));
        for n in 0..200 {
            let log = state.action_log(&format!("module-{n}")).await.unwrap();
            log.write().await.push("completed action");
        }
        let logs = state.logs.read().await;
        assert_eq!(logs.len(), 128);
        assert_eq!(
            logs["active"].read().await.lines.back().unwrap(),
            "foreground output"
        );
        drop(logs);
        let completed = state.action_log("completed").await.unwrap();
        completed.write().await.push("retained after completion");
        drop(completed);
        assert_eq!(
            state.logs.read().await["completed"]
                .read()
                .await
                .lines
                .back()
                .unwrap(),
            "retained after completion"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[tokio::test]
    #[cfg(unix)]
    async fn foreground_and_background_actions_publish_output_in_the_module_log() {
        let root = test_root();
        let state = ModulesState::new(&root);
        let mut foreground = Command::new("sh");
        foreground.args(["-c", "printf foreground-visible"]);
        let result = run_foreground(
            foreground,
            root.clone(),
            state.action_log("foreground").await.unwrap(),
            5,
        )
        .await
        .unwrap();
        assert_eq!(result["stdout"], "foreground-visible");
        assert_eq!(
            state.logs.read().await["foreground"]
                .read()
                .await
                .lines
                .back()
                .unwrap(),
            "foreground-visible"
        );
        let mut background = Command::new("sh");
        background.args(["-c", "printf 'background-visible\\n'; sleep 20"]);
        state
            .spawn_background_action(
                "background",
                background,
                root.clone(),
                state.action_log("background").await.unwrap(),
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let log = state.logs.read().await["background"].clone();
                if log
                    .read()
                    .await
                    .lines
                    .iter()
                    .any(|line| line == "background-visible")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        state.stop("background").await.unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_module_jobs_reap_descendants_after_stop_drop_and_parent_exit() {
        use std::ffi::c_void;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
            fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
            fn TerminateProcess(handle: *mut c_void, code: u32) -> i32;
            fn CloseHandle(handle: *mut c_void) -> i32;
        }
        struct ChildHandle(*mut c_void);
        impl Drop for ChildHandle {
            fn drop(&mut self) {
                unsafe {
                    // Keep a failing regression from leaving its test child.
                    TerminateProcess(self.0, 1);
                    CloseHandle(self.0);
                }
            }
        }
        let root = test_root();
        for mode in ["stop", "drop", "parent-exit"] {
            let dir = root.join(format!("{mode} Tiếng Việt ' & !"));
            fs::create_dir(&dir).await.unwrap();
            let gate = dir.join("gate");
            let pid_file = dir.join("child-pid");
            let state = ModulesState::new(&root);
            let mut command = Command::new("powershell.exe");
            command
                .args([
                    "-NoLogo", "-NoProfile", "-NonInteractive", "-Command",
                    r#"$ErrorActionPreference='Stop'; while(-not (Test-Path -LiteralPath $env:WINMNG_MODULE_TEST_GATE)){Start-Sleep -Milliseconds 20}; $child=Start-Process -FilePath $env:COMSPEC -ArgumentList '/D /C ping -n 120 127.0.0.1 > nul' -WindowStyle Hidden -PassThru; [IO.File]::WriteAllText($env:WINMNG_MODULE_TEST_PID, [string]$child.Id); if($env:WINMNG_MODULE_TEST_EXIT -eq '1'){exit}; while($true){Start-Sleep -Seconds 1}"#,
                ])
                .env("WINMNG_MODULE_TEST_GATE", &gate)
                .env("WINMNG_MODULE_TEST_PID", &pid_file)
                .env("WINMNG_MODULE_TEST_EXIT", if mode == "parent-exit" { "1" } else { "0" });
            state
                .spawn_background_action(
                    "descendant",
                    command,
                    dir,
                    state.action_log("descendant").await.unwrap(),
                )
                .await
                .unwrap();
            // Allow descendants only after the parent has joined its job.
            fs::write(&gate, b"go").await.unwrap();
            let pid = tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    if let Ok(text) = fs::read_to_string(&pid_file).await
                        && let Ok(pid) = text.trim().parse::<u32>()
                    {
                        break pid;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            let child = ChildHandle(unsafe { OpenProcess(0x0010_0001, 0, pid) });
            assert!(
                !child.0.is_null(),
                "cannot inspect child: {}",
                std::io::Error::last_os_error()
            );
            assert_eq!(unsafe { WaitForSingleObject(child.0, 0) }, 258);
            if mode == "parent-exit" {
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        if state
                            .processes
                            .lock()
                            .await
                            .get_mut("descendant")
                            .unwrap()
                            .child
                            .try_wait()
                            .unwrap()
                            .is_some()
                        {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                })
                .await
                .unwrap();
            }
            if mode != "drop" {
                state.stop("descendant").await.unwrap();
            }
            drop(state);
            tokio::time::timeout(Duration::from_secs(5), async {
                while unsafe { WaitForSingleObject(child.0, 0) } == 258 {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(
                unsafe { WaitForSingleObject(child.0, 0) },
                0,
                "descendant survived {mode}"
            );
        }
        fs::remove_dir_all(root).await.unwrap();
    }
    #[test]
    fn module_capacity_ignores_internal_staging_and_updates_work_at_limit() {
        let root = test_root();
        for n in 0..MAX_MODULES {
            std::fs::create_dir(root.join(format!(".import-{n}"))).unwrap();
        }
        ensure_module_capacity(&root).unwrap();
        for n in 0..MAX_MODULES {
            std::fs::create_dir(root.join(format!("module-{n}"))).unwrap();
        }
        assert_eq!(
            ensure_module_capacity(&root).unwrap_err().0,
            StatusCode::CONFLICT
        );
        let stage = package(&root, json!({"id":"module-0","html":"updated"}), &[]);
        assert!(install_staged(&root, &stage, Some("module-0")).unwrap());
        let extra = package(&root, json!({"id":"extra"}), &[]);
        assert_eq!(
            install_staged(&root, &extra, None).unwrap_err().0,
            StatusCode::CONFLICT
        );
        assert!(!root.join("extra").exists());
        drop((stage, extra));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    #[cfg(unix)]
    fn updates_reject_installed_symlinks_without_changing_link_targets() {
        let root = test_root();
        let dir = root.join("demo");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(root.join("outside.txt"), b"outside").unwrap();
        std::os::unix::fs::symlink(root.join("outside.txt"), dir.join("link")).unwrap();
        let stage = package(&root, json!({"id":"demo"}), &[("link", b"changed")]);
        assert!(install_staged(&root, &stage, Some("demo")).is_err());
        assert!(
            std::fs::symlink_metadata(dir.join("link"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read(root.join("outside.txt")).unwrap(), b"outside");
        drop(stage);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[tokio::test]
    async fn html_gui_sources_work_without_kind_and_preserve_legacy_manifests() {
        let root = test_root();
        let dir = root.join("modules/gui_test");
        fs::create_dir_all(&dir).await.unwrap();
        let inline_html = "<p>Tiếng Việt 😀</p>";
        let file_html = "<p>HTML from module file</p>";
        fs::write(dir.join("custom.html"), file_html).await.unwrap();
        fs::write(dir.join("gui.html"), file_html).await.unwrap();
        let state = ModulesState::new(&root);
        for (manifest, expected) in [
            (json!({"html":inline_html}), inline_html),
            (json!({"gui":{"html":inline_html}}), inline_html),
            (json!({"gui":{"file":"custom.html"}}), file_html),
            (json!({"gui":{"kind":"HTML"}}), file_html),
            (json!({"gui":{"type":"html"}}), file_html),
        ] {
            fs::write(dir.join("manifest.json"), manifest.to_string())
                .await
                .unwrap();
            assert!(gui_available(&state, "gui_test", &manifest).await.unwrap());
            assert_eq!(fragment(&state, "gui_test").await.unwrap(), expected);
        }
        fs::write(dir.join("manifest.json"), b"{}").await.unwrap();
        assert_eq!(
            fragment(&state, "gui_test").await.unwrap_err().0,
            StatusCode::NOT_FOUND
        );
        assert!(!gui_available(&state, "gui_test", &json!({})).await.unwrap());
        assert!(
            gui_available(&state, "gui_test", &json!({"gui":{"file":"missing.html"}}))
                .await
                .is_err()
        );
        assert!(
            gui_available(&state, "gui_test", &json!({"gui":{"file":"../outside.html"}}))
                .await
                .is_err()
        );
        fs::write(dir.join("oversized.html"), b"").await.unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(dir.join("oversized.html"))
            .await
            .unwrap()
            .set_len(MAX_EDIT_BYTES + 1)
            .await
            .unwrap();
        assert!(
            gui_available(&state, "gui_test", &json!({"gui":{"file":"oversized.html"}}))
                .await
                .is_err()
        );
        fs::remove_dir_all(root).await.unwrap();
    }
    #[test]
    fn rejects_traversal_and_symlink_parents() {
        let root = test_root();
        std::fs::create_dir_all(root.join("module")).unwrap();
        assert!(resolve(&root, "../other").is_err());
        assert!(resolve(&root, "/etc/passwd").is_err());
        #[cfg(windows)]
        assert!(resolve(&root, "x\\..\\escape").is_err());
        assert!(
            resolve(&root, "new/path.txt")
                .unwrap()
                .starts_with(root.canonicalize().unwrap())
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.parent().unwrap(), root.join("outside")).unwrap();
            assert!(resolve(&root, "outside/new/subdir/file").is_err());
        }
        std::fs::remove_dir_all(root).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn module_ids_cannot_alias_the_modules_root() {
        let root = test_root();
        let modules = root.join("modules");
        std::fs::create_dir_all(&modules).unwrap();
        std::os::unix::fs::symlink(&modules, modules.join("alias")).unwrap();
        let state = ModulesState::new(&root);
        assert!(state.dir("alias").is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[tokio::test]
    async fn atomic_file_replace_keeps_existing_permissions() {
        let root = test_root();
        let source = root.join("new");
        let destination = root.join("entry");
        fs::write(&source, b"new entry").await.unwrap();
        fs::write(&destination, b"old entry").await.unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        replace_file(&source, &destination).await.unwrap();
        assert_eq!(fs::read(&destination).await.unwrap(), b"new entry");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&destination)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o755
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }
    #[tokio::test]
    async fn long_vietnamese_log_lines_preserve_utf8_boundaries() {
        let text = format!(
            "{}{}",
            "a".repeat(MAX_LOG_LINE - 1),
            "ếđ😀tiếng Việt".repeat(100)
        );
        let output = Arc::new(RwLock::new(LogBuffer::default()));
        capture_logs(output.clone(), text.as_bytes(), false).await;
        let output = output.read().await;
        assert_eq!(output.lines.iter().cloned().collect::<String>(), text);
    }
    #[cfg(not(windows))]
    #[test]
    fn linux_paths_can_contain_colons() {
        assert_eq!(filename("config:v2.txt").unwrap(), "config:v2.txt");
        assert_eq!(filename("name\\literal.txt").unwrap(), "name\\literal.txt");
        let root = test_root();
        let path = resolve(&root, "name\\literal.txt").unwrap();
        assert_eq!(relative_path(&root, &path), "name\\literal.txt");
        std::fs::remove_dir_all(root).unwrap();
    }
    #[tokio::test]
    async fn output_readers_stay_attached_to_their_run() {
        let old = Arc::new(RwLock::new(LogBuffer::default()));
        let current = Arc::new(RwLock::new(LogBuffer::default()));
        let (mut writer, reader) = tokio::io::duplex(32);
        let task = tokio::spawn(capture_logs(old.clone(), reader, false));
        writer.write_all(b"old-run\n").await.unwrap();
        drop(writer);
        task.await.unwrap();
        assert_eq!(
            old.read().await.lines.back().map(String::as_str),
            Some("old-run")
        );
        assert!(current.read().await.lines.is_empty());
    }
    #[tokio::test]
    #[cfg(unix)]
    async fn stop_drains_partial_lines_and_restart_gets_a_new_buffer() {
        let root = test_root();
        let dir = root.join("modules/test");
        fs::create_dir_all(&dir).await.unwrap();
        fs::write(
            dir.join("manifest.json"),
            br#"{"id":"test","entry":"run.sh"}"#,
        )
        .await
        .unwrap();
        fs::write(dir.join("run.sh"), b"printf first; touch ready; sleep 20")
            .await
            .unwrap();
        let state = Arc::new(ModulesState::new(&root));
        state.start("test").await.unwrap();
        let old = state.logs.read().await["test"].clone();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !dir.join("ready").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        state.stop("test").await.unwrap();
        assert_eq!(
            old.read().await.lines.back().map(String::as_str),
            Some("first")
        );
        fs::remove_file(dir.join("ready")).await.unwrap();
        fs::write(dir.join("run.sh"), b"printf second; touch ready; sleep 20")
            .await
            .unwrap();
        state.start("test").await.unwrap();
        let new = state.logs.read().await["test"].clone();
        assert!(!Arc::ptr_eq(&old, &new));
        tokio::time::timeout(Duration::from_secs(3), async {
            while !dir.join("ready").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        state.stop("test").await.unwrap();
        assert_eq!(
            new.read().await.lines.back().map(String::as_str),
            Some("second")
        );
        assert_eq!(
            old.read().await.lines.back().map(String::as_str),
            Some("first")
        );
        fs::remove_dir_all(root).await.unwrap();
    }
    #[tokio::test]
    #[cfg(unix)]
    async fn dropping_a_manager_does_not_keep_running_modules_alive() {
        let root = test_root();
        let dir = root.join("modules/test");
        fs::create_dir_all(&dir).await.unwrap();
        fs::write(
            dir.join("manifest.json"),
            br#"{"id":"test","entry":"run.sh"}"#,
        )
        .await
        .unwrap();
        fs::write(dir.join("run.sh"), b"sleep 20").await.unwrap();
        let state = Arc::new(ModulesState::new(&root));
        state.start("test").await.unwrap();
        let weak = Arc::downgrade(&state);
        drop(state);
        tokio::time::timeout(Duration::from_secs(2), async {
            while weak.upgrade().is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        fs::remove_dir_all(root).await.unwrap();
    }
    #[test]
    fn log_buffer_has_a_hard_memory_limit() {
        let mut log = LogBuffer::default();
        for _ in 0..500 {
            log.push(&"é".repeat(9000));
        }
        assert!(log.bytes <= MAX_LOG_BYTES);
        assert!(log.lines.len() <= 300);
        assert!(log.lines.iter().all(|x| x.len() <= MAX_LOG_LINE + 20));
    }
    #[test]
    fn imports_nested_root_and_rejects_zip_escape() {
        let root = test_root();
        let archive = root.join("module.zip");
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            z.start_file("wrapped/manifest.json", o).unwrap();
            z.write_all(br#"{"id":"demo","entry":"run.sh"}"#).unwrap();
            z.start_file("wrapped/run.sh", o).unwrap();
            z.write_all(b"echo hello").unwrap();
            z.start_file("wrapped/data/nested.txt", o).unwrap();
            z.write_all(b"nested").unwrap();
            z.finish().unwrap();
        }
        let stage = stage_module(&root, &archive).unwrap();
        assert_eq!(stage.id, "demo");
        assert_eq!(
            std::fs::read(stage.directory.join("data/nested.txt")).unwrap(),
            b"nested"
        );
        drop(stage);
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            z.start_file("manifest.json", o).unwrap();
            z.write_all(br#"{"id":"demo","entry":"run.sh"}"#).unwrap();
            z.start_file("../escape", o).unwrap();
            z.write_all(b"bad").unwrap();
            z.finish().unwrap();
        }
        assert!(stage_module(&root, &archive).is_err());
        assert!(!root.parent().unwrap().join("escape").exists());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn zip_rejects_wrapper_parent_paths_case_collisions_and_ambiguous_roots() {
        let root = test_root();
        let archive = root.join("bad.zip");
        for paths in [
            vec!["wrapped/manifest.json", "wrapped/../escape.txt"],
            vec!["manifest.json", "main.txt", "MAIN.TXT"],
            vec!["first/manifest.json", "second/manifest.json"],
        ] {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
            for path in paths {
                zip.start_file(path, zip::write::SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(br#"{"id":"demo","html":"<p>demo</p>"}"#)
                    .unwrap();
            }
            zip.finish().unwrap();
            assert!(stage_module(&root, &archive).is_err());
            assert!(!root.join("escape.txt").exists());
        }
        std::fs::remove_dir_all(root).unwrap();
    }
    #[tokio::test]
    #[cfg(unix)]
    async fn processes_start_once_stop_and_reap() {
        let root = test_root();
        let dir = root.join("modules/test");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("manifest.json"),
            br#"{"id":"test","entry":"run.sh"}"#,
        )
        .unwrap();
        std::fs::write(dir.join("run.sh"), b"echo module-started\nsleep 20\n").unwrap();
        let manager = Arc::new(ModulesState::new(&root));
        manager.start("test").await.unwrap();
        assert!(manager.is_running("test").await);
        assert_eq!(
            manager.start("test").await.unwrap()["message"],
            "already running"
        );
        manager.stop("test").await.unwrap();
        assert!(!manager.is_running("test").await);
        std::fs::remove_dir_all(root).unwrap();
    }
}
