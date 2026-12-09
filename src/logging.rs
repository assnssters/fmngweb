//! Bounded diagnostics for the current server invocation.
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_LOG_BYTES: u64 = 1024 * 1024;
const MAX_LINE_BYTES: usize = 16 * 1024;
static LOG_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Begin a new invocation with an empty log in the configured data directory.
pub fn initialize(root: &Path) -> io::Result<()> {
    fs::create_dir_all(root)?;
    let path = root.join("winmng.log");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&path)?;
    *LOG_PATH
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(path);
    Ok(())
}

/// Emit diagnostics to the launching terminal and the bounded scratch log.
/// A fatal process exit leaves its last error available until the next start.
pub fn error(message: impl AsRef<str>) {
    let message = message.as_ref();
    eprintln!("WinMNG: {message}");
    if let Err(error) = append(message) {
        eprintln!("WinMNG: cannot write diagnostic log: {error}");
    }
}

fn append(message: &str) -> io::Result<()> {
    let guard = LOG_PATH
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(path) = guard.as_ref() else {
        return Ok(());
    };
    let mut text = message.replace(['\r', '\n'], " ");
    if text.len() > MAX_LINE_BYTES {
        let mut cut = MAX_LINE_BYTES;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push_str(" …[truncated]");
    }
    let truncate = fs::metadata(path)
        .map(|metadata| metadata.len().saturating_add(text.len() as u64 + 64) > MAX_LOG_BYTES)
        .unwrap_or(false);
    let mut options = OpenOptions::new();
    options.create(true).write(true);
    if truncate {
        options.truncate(true);
    } else {
        options.append(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    writeln!(file, "[{now}] ERROR: {text}")?;
    file.flush()
}

/// Clear the diagnostic scratchpad on a clean shutdown.
pub fn clear() {
    let path = LOG_PATH
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(path) = path
        && let Err(error) = fs::remove_file(path)
        && error.kind() != io::ErrorKind::NotFound
    {
        eprintln!("WinMNG: cannot clear diagnostic log: {error}");
    }
}
