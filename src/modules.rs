//! Manifest based native modules, bounded output, streamed uploads and confined files.
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::StatusCode,
    response::{Html, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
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
    sync::{Mutex, RwLock},
    task::JoinHandle,
};

use crate::{ApiError, AppState};
type Result<T> = std::result::Result<T, ApiError>;
const MAX_LOG_BYTES: usize = 80_000;
const MAX_LOG_LINE: usize = 8_000;
const MAX_ARCHIVE_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_EDIT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_MODULES: usize = 64;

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
}
impl Drop for ModuleProcess {
    fn drop(&mut self) {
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
    operations: Mutex<()>,
    processes: Mutex<HashMap<String, ModuleProcess>>,
    logs: RwLock<HashMap<String, SharedLog>>,
    shutting_down: AtomicBool,
    client: reqwest::Client,
}

impl ModulesState {
    pub fn new(root: &FsPath) -> Self {
        Self {
            root: root.join("modules"),
            operations: Mutex::new(()),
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
    async fn manifest(&self, id: &str) -> Result<Value> {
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
    async fn is_running(&self, id: &str) -> bool {
        let finished = {
            let mut processes = self.processes.lock().await;
            if let Some(process) = processes.get_mut(id)
                && matches!(process.child.try_wait(), Ok(None))
            {
                return true;
            }
            processes.remove(id)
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
        if children.contains_key(id) {
            return Ok(json!({"status":"ok","message":"already running"}));
        }
        if children.len() >= MAX_MODULES {
            return Err(bad("too many running modules"));
        }
        let mut child = command.spawn()?;
        let pid = child.id();
        let output = Arc::new(RwLock::new(LogBuffer::default()));
        let mut readers = Vec::with_capacity(2);
        if let Some(out) = child.stdout.take() {
            readers.push(tokio::spawn(capture_logs(output.clone(), out, false)));
        }
        if let Some(err) = child.stderr.take() {
            readers.push(tokio::spawn(capture_logs(output.clone(), err, true)));
        }
        {
            let mut logs = self.logs.write().await;
            if logs.len() >= 128
                && !logs.contains_key(id)
                && let Some(stale) = logs
                    .keys()
                    .find(|module_id| !children.contains_key(*module_id))
                    .cloned()
            {
                logs.remove(&stale);
            }
            logs.insert(id.to_owned(), output);
        }
        children.insert(
            id.to_owned(),
            ModuleProcess {
                child,
                pid,
                readers,
            },
        );
        // A task holds only a Weak reference between ticks: dropping a manager
        // must release its children, readers and log buffers without shutdown().
        let state = Arc::downgrade(self);
        let module_id = id.to_owned();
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
        let mut child = command.spawn()?;
        let pid = child.id();
        let mut readers = Vec::with_capacity(2);
        if let Some(stdout) = child.stdout.take() {
            readers.push(tokio::spawn(capture_logs(output.clone(), stdout, false)));
        }
        if let Some(stderr) = child.stderr.take() {
            readers.push(tokio::spawn(capture_logs(output, stderr, true)));
        }
        let mut processes = self.processes.lock().await;
        if processes.len() >= MAX_MODULES {
            let _ = child.start_kill();
            return Err(bad("too many running modules"));
        }
        processes.insert(
            id.to_owned(),
            ModuleProcess {
                child,
                pid,
                readers,
            },
        );
        Ok(())
    }
    async fn stop(&self, id: &str) -> Result<()> {
        validate_id(id)?;
        // Never hold the shared map lock while waiting on OS processes or pipes.
        let process = { self.processes.lock().await.remove(id) };
        if let Some(process) = process {
            finish_process(process).await;
        }
        Ok(())
    }
    pub async fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::Release);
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
    if let Some(pid) = process.pid {
        let mut taskkill = Command::new("taskkill.exe");
        taskkill
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(0x08000000)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let _ = tokio::time::timeout(Duration::from_secs(5), taskkill.status()).await;
        process.pid = None;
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
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
    {
        return Err(bad("invalid module id"));
    }
    Ok(())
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
    let mut child = command.spawn()?;
    let pid = child.id();
    let stdout = tokio::spawn(read_action_output(
        child.stdout.take().unwrap(),
        log.clone(),
        false,
    ));
    let stderr = tokio::spawn(read_action_output(child.stderr.take().unwrap(), log, true));
    let mut process = ModuleProcess {
        child,
        pid,
        readers: Vec::new(),
    };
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
async fn rename_replace(source: &FsPath, destination: &FsPath) -> std::io::Result<()> {
    #[cfg(not(windows))]
    {
        fs::rename(source, destination).await
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
        }
        let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
        let destination: Vec<u16> = destination
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        tokio::task::spawn_blocking(move || {
            if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), 0x1 | 0x8) } == 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        })
        .await
        .map_err(std::io::Error::other)?
    }
}
pub(crate) async fn replace_file(source: &FsPath, destination: &FsPath) -> Result<()> {
    let permissions = match fs::metadata(destination).await {
        Ok(metadata) if metadata.is_file() => Some(metadata.permissions()),
        Ok(_) => return Err(bad("destination must be a regular file")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    // Atomic saves and uploads must not remove executable bits from an existing
    // native entry, nor expose a partially copied file on a different volume.
    if let Some(permissions) = permissions.as_ref() {
        fs::set_permissions(source, permissions.clone()).await?;
    }
    if let Err(error) = rename_replace(source, destination).await {
        if error.kind() != std::io::ErrorKind::CrossesDevices {
            return Err(error.into());
        }
        let stage = TempFile(
            destination
                .parent()
                .ok_or_else(|| bad("invalid destination"))?
                .join(format!(".upload-{}", crate::random_id())),
        );
        fs::copy(source, &stage.0).await?;
        if let Some(permissions) = permissions {
            fs::set_permissions(&stage.0, permissions).await?;
        }
        rename_replace(&stage.0, destination).await?;
        fs::remove_file(source).await?;
    }
    Ok(())
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/modules/list", get(list))
        .route("/api/modules/detail", get(detail))
        .route(
            "/api/modules/import",
            post(import_zip).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/modules/run", post(run))
        .route("/api/modules/stop", post(stop))
        .route("/api/modules/restart", post(restart))
        .route("/api/modules/delete", post(delete_module))
        .route("/api/modules/logs", get(logs))
        .route("/api/modules/shell_exec", post(shell_exec))
        .route("/api/modules/config", post(config_set))
        .route("/api/modules/action", post(action))
        .route(
            "/api/modules/upload_data",
            post(upload_data).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/modules/gui_fragment", get(gui_fragment))
        .route("/app_modules/{id}/gui_frame", get(gui_frame))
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
    Ok(Json(
        json!({"id":id,"manifest":manifest,"running":s.modules.is_running(id).await,"config":s.modules.config(id).await?,"platform":platform()}),
    ))
}
async fn run(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let id = id(&v)?;
    let _op = s.modules.operations.lock().await;
    Ok(Json(s.modules.start(id).await?))
}
async fn stop(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let id = id(&v)?;
    let _op = s.modules.operations.lock().await;
    s.modules.stop(id).await?;
    Ok(Json(json!({"status":"ok"})))
}
async fn restart(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let id = id(&v)?;
    let _op = s.modules.operations.lock().await;
    s.modules.stop(id).await?;
    Ok(Json(s.modules.start(id).await?))
}
async fn delete_module(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let id = id(&v)?;
    let _op = s.modules.operations.lock().await;
    s.modules.stop(id).await?;
    let dir = s.modules.dir(id)?;
    fs::remove_dir_all(dir).await?;
    s.modules.logs.write().await.remove(id);
    Ok(Json(json!({"status":"ok"})))
}
async fn logs(
    State(s): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let id = query_id(&q)?;
    s.modules.manifest(id).await?;
    let output = s.modules.logs.read().await.get(id).cloned();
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
    let output = s.modules.logs.read().await.get(id).cloned();
    let mut out =
        crate::shell::execute_command(cmd, &s.modules.dir(id)?, Duration::from_secs(30)).await?;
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
    s.modules.manifest(id).await?;
    let values = v["values"]
        .as_object()
        .or_else(|| v["config"].as_object())
        .ok_or_else(|| bad("values must be object"))?;
    let _op = s.modules.operations.lock().await;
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
    let action_id = v["action_id"].as_str().unwrap_or("");
    let m = s.modules.manifest(id).await?;
    let action = m["ui"]["actions"]
        .as_array()
        .and_then(|a| a.iter().find(|x| x["id"].as_str() == Some(action_id)))
        .ok_or_else(|| notfound("action not found"))?;
    let _op = s.modules.operations.lock().await;
    let mut config = s.modules.config(id).await?;
    if let Some(values) = v["values"].as_object().or_else(|| v["config"].as_object()) {
        config
            .as_object_mut()
            .ok_or_else(|| bad("config must be object"))?
            .extend(values.clone());
        s.modules.save_config(id, &config).await?;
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
    let log = s
        .modules
        .logs
        .read()
        .await
        .get(id)
        .cloned()
        .unwrap_or_else(|| Arc::new(RwLock::new(LogBuffer::default())));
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
    while let Some(mut f) = multipart
        .next_field()
        .await
        .map_err(|e| bad(e.to_string()))?
    {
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
    let _op = s.modules.operations.lock().await;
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
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}
fn stage_module(root: &FsPath, archive: &FsPath) -> Result<StagedModule> {
    let mut zip =
        zip::ZipArchive::new(std::fs::File::open(archive)?).map_err(|e| bad(e.to_string()))?;
    if zip.len() > 10_000 {
        return Err(bad("too many archive entries"));
    }
    let mut candidate = None;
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
        if entry.name().contains('\\') || (cfg!(windows) && entry.name().contains(':')) {
            return Err(bad("invalid archive path"));
        }
        if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            return Err(bad("module archives cannot contain symbolic links"));
        }
        if path.file_name() == Some(std::ffi::OsStr::new("manifest.json"))
            && path.components().count() <= 2
        {
            if candidate
                .as_ref()
                .is_some_and(|x: &PathBuf| x.components().count() <= path.components().count())
            {
                continue;
            }
            candidate = Some(path.to_owned());
        }
    }
    let manifest_path =
        candidate.ok_or_else(|| bad("manifest.json is required at root or first level"))?;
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
    let entry = m["entry"]
        .as_str()
        .ok_or_else(|| bad("manifest entry is required"))?;
    let entry = resolve(&stage.directory, entry)?;
    if !entry.is_file() {
        return Err(bad("entry file not found"));
    }
    Ok(stage)
}
async fn import_zip(State(s): State<AppState>, mp: Multipart) -> Result<Json<Value>> {
    let upload = read_upload(&s.root, mp, 128 * 1024 * 1024).await?;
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
        let _op = s.modules.operations.lock().await;
        let destination = s.modules.root.join(&id);
        match fs::symlink_metadata(&destination).await {
            Ok(_) => {
                s.modules.dir(&id)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&destination).await?;
            }
            Err(error) => return Err(error.into()),
        }
        let directory = s.modules.dir(&id)?;
        let temporary = directory.join(format!(".manifest-{}.tmp", crate::random_id()));
        let _guard = TempFile(temporary.clone());
        fs::write(&temporary, bytes).await?;
        replace_file(&temporary, &resolve(&directory, "manifest.json")?).await?;
        return Ok(Json(json!({"status":"ok","module_id":id})));
    }
    if !filename.ends_with(".zip") {
        return Err(bad("Only .json or .zip supported"));
    }
    fs::create_dir_all(&s.modules.root).await?;
    let root = s.modules.root.clone();
    let path = upload.tempfile.0.clone();
    let stage = tokio::task::spawn_blocking(move || stage_module(&root, &path))
        .await
        .map_err(|e| bad(e.to_string()))??;
    let _op = s.modules.operations.lock().await;
    s.modules.stop(&stage.id).await?;
    let dest = s.modules.root.join(&stage.id);
    if let Ok(md) = fs::symlink_metadata(&dest).await
        && md.file_type().is_symlink()
    {
        return Err(bad("module destination cannot be a link"));
    }
    let backup = s
        .modules
        .root
        .join(format!(".previous-{}", crate::random_id()));
    let existed = fs::try_exists(&dest).await?;
    if existed {
        fs::rename(&dest, &backup).await?;
    }
    if let Err(e) = fs::rename(&stage.directory, &dest).await {
        if existed {
            let _ = fs::rename(&backup, &dest).await;
        }
        return Err(e.into());
    }
    if existed {
        let _ = fs::remove_dir_all(backup).await;
    }
    s.modules.logs.write().await.remove(&stage.id);
    Ok(Json(json!({"status":"ok","module_id":stage.id})))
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
    for path in checked {
        let md = fs::symlink_metadata(&path).await?;
        if md.is_dir() {
            fs::remove_dir_all(path).await?;
        } else {
            fs::remove_file(path).await?;
        }
    }
    Ok(Json(json!({"status":"ok"})))
}
async fn file_copy(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let dir = s.modules.dir(id(&v)?)?;
    let dest = resolve(&dir, v["dest"].as_str().unwrap_or(""))?;
    fs::create_dir_all(&dest).await?;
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
        let src2 = src.clone();
        tokio::task::spawn_blocking(move || crate::files::copy_path(&src2, &out))
            .await
            .map_err(|e| bad(e.to_string()))??;
    }
    Ok(Json(json!({"status":"ok"})))
}
async fn file_rename(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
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
    crate::files::stream_download(path).await
}

const EMBED_SHELL: &str = r#"
<div id="__am_embed_shell_root" style="margin-top:14px;padding-top:12px;border-top:1px solid var(--card-border,#444)">
  <div style="font-size:12px;font-weight:600;margin-bottom:6px">Shell (module)</div>
  <div style="display:flex;gap:6px;margin-bottom:6px"><input id="__am_embed_sh_in" placeholder="Lệnh…" class="am-input" style="flex:1"><button type="button" class="theme-btn" id="__am_embed_sh_go">Run</button></div>
  <pre id="__am_embed_sh_out" style="max-height:240px;overflow:auto;white-space:pre-wrap"></pre>
</div>
<script>(function(){const input=document.getElementById('__am_embed_sh_in'),out=document.getElementById('__am_embed_sh_out'),go=document.getElementById('__am_embed_sh_go');go.onclick=async()=>{if(!input.value.trim())return;out.textContent='Running…';try{let j=await moduleShell(input.value);out.textContent=j.error||((j.stdout||'')+(j.stderr?'\n[stderr]\n'+j.stderr:''))||'(empty)';if(typeof modulePrint==='function')modulePrint(out.textContent)}catch(e){out.textContent=String(e)}};input.addEventListener('keydown',e=>{if(e.key==='Enter')go.click()})})();</script>
"#;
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
            assert_eq!(fragment(&state, "gui_test").await.unwrap(), expected);
        }
        fs::write(dir.join("manifest.json"), b"{}").await.unwrap();
        assert_eq!(
            fragment(&state, "gui_test").await.unwrap_err().0,
            StatusCode::NOT_FOUND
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
        assert!(resolve(&root, "new/path.txt").unwrap().starts_with(&root));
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
