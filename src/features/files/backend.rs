//! File operations use streaming I/O; archive and directory work stays off the async executor.
#[cfg(all(test, unix))]
use crate::common::fs::stream_download;
use crate::common::fs::{copy_path, download_with_range, open_regular_file};
use crate::{ApiError, AppState};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Multipart, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::Response,
    routing::{get, post},
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    net::IpAddr,
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const EDIT_LIMIT: u64 = 16 * 1024 * 1024;
const MAX_TASKS: usize = 128;
const MAX_ACTIVE_TASKS: usize = 8;
/// Hard cap for one `/api/files/wget` download, enforced while streaming.
const MAX_DOWNLOAD: u64 = 512 * 1024 * 1024;
const MAX_REDIRECTS: usize = 10;
// Uploads stream to disk, so the body limit is disabled on the route and these
// caps are enforced per chunk instead of buffering the request in memory.
const MAX_UPLOAD_FILE: u64 = 256 * 1024 * 1024;
const MAX_UPLOAD_TOTAL: u64 = 1024 * 1024 * 1024;
/// A client that stalls mid-upload holds a connection permit, so every body
/// read is bounded: silence for this long aborts the upload.
const UPLOAD_IDLE: Duration = Duration::from_secs(60);
/// Overall budget for one upload request, even if the client keeps trickling
/// bytes just under the idle limit.
const UPLOAD_TOTAL_TIME: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Serialize)]
struct Transfer {
    name: String,
    pct: i32,
    done: bool,
    error: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    started: f64,
}

pub struct FilesState {
    transfers: Mutex<BTreeMap<String, Transfer>>,
    client: reqwest::Client,
    upload_dir: PathBuf,
    seven: Option<PathBuf>,
}

impl FilesState {
    pub fn new(root: &Path) -> Self {
        Self {
            transfers: Mutex::new(BTreeMap::new()),
            // Redirects are followed manually so every target can be revalidated.
            client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(15))
                .timeout(Duration::from_secs(300))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_default(),
            upload_dir: root.join(".runtime/uploads"),
            seven: ["7z", "7za", "7zr"]
                .iter()
                .find_map(|name| executable(name)),
        }
    }

    fn add_task(&self, name: String, kind: &str) -> Result<String, ApiError> {
        let mut tasks = self.transfers.lock().unwrap_or_else(|e| e.into_inner());
        if tasks.values().filter(|t| !t.done).count() >= MAX_ACTIVE_TASKS {
            return Err(ApiError(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many active transfers".into(),
            ));
        }
        while tasks.len() >= MAX_TASKS {
            let oldest = tasks
                .iter()
                .filter(|(_, t)| t.done)
                .min_by(|a, b| a.1.started.total_cmp(&b.1.started))
                .map(|(id, _)| id.clone());
            if let Some(id) = oldest {
                tasks.remove(&id);
            } else {
                break;
            }
        }
        let id = crate::random_id();
        tasks.insert(
            id.clone(),
            Transfer {
                name,
                pct: 0,
                done: false,
                error: None,
                kind: kind.into(),
                started: crate::now(),
            },
        );
        Ok(id)
    }

    fn progress(&self, id: &str, pct: i32) {
        if let Some(task) = self
            .transfers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(id)
        {
            task.pct = pct.clamp(-1, 100);
        }
    }

    fn finish(&self, id: &str, result: Result<(), String>) {
        if let Some(task) = self
            .transfers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(id)
        {
            task.done = true;
            match result {
                Ok(()) => task.pct = 100,
                Err(error) => task.error = Some(error),
            }
        }
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/files/list", post(files_list))
        .route("/api/files/create", post(files_create))
        .route("/api/files/pick", post(files_pick))
        .route("/api/files/search", post(files_search))
        .route("/api/files/drives", get(files_drives))
        .route("/api/files/download", get(files_download))
        .route(
            "/api/files/upload",
            post(files_upload).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/files/delete", post(files_delete))
        .route("/api/files/rename", post(files_rename))
        .route("/api/files/properties", post(files_properties))
        .route("/api/files/read", post(files_read))
        .route(
            "/api/files/write",
            // A JSON escape may use six bytes per decoded byte (for example \u0000).
            post(files_write).layer(DefaultBodyLimit::max(6 * EDIT_LIMIT as usize + 64 * 1024)),
        )
        .route("/api/files/compress", post(files_compress))
        .route("/api/files/extract", post(files_extract))
        .route("/api/files/archive/capabilities", get(archive_capabilities))
        .route("/api/files/archive/start", post(archive_start))
        .route("/api/files/paste", post(files_paste))
        .route("/api/files/wget", post(files_wget))
        .route("/api/files/transfers", get(files_transfers))
        .route("/api/files/transfers/clear", post(files_transfers_clear))
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, message.into())
}
fn err(message: impl Into<String>) -> ApiError {
    ApiError(StatusCode::INTERNAL_SERVER_ERROR, message.into())
}
fn required<'a>(data: &'a Value, key: &str) -> Result<&'a str, ApiError> {
    data.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| bad(format!("{key} is required")))
}

#[cfg(windows)]
const DEFAULT_PATH: &str = "C:\\";
#[cfg(not(windows))]
const DEFAULT_PATH: &str = "/";

/// Paths always use the server operating system's native syntax. In particular,
/// backslashes and colons are ordinary filename characters on Unix.
pub fn native_path(raw: &str) -> PathBuf {
    PathBuf::from(raw)
}

fn client_path(path: &Path) -> String {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let display = absolute.to_string_lossy().into_owned();
    #[cfg(windows)]
    {
        // canonicalize() uses extended-length paths internally. Expose the usual
        // drive or UNC form to the browser while keeping filesystem paths native.
        if let Some(unc) = display.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}");
        }
        if let Some(path) = display.strip_prefix(r"\\?\") {
            return path.to_string();
        }
    }
    display
}

fn json_path(data: &Value, key: &str) -> Result<PathBuf, ApiError> {
    path_from_required_string(required(data, key)?)
}

/// Build a native path from client text. A name shown lossily contains U+FFFD,
/// which can never address the original non-UTF-8 entry. If the exact path
/// exists it is a genuine replacement character and is used; otherwise a
/// sibling whose lossy name matches means the client meant a different file,
/// so refuse instead of silently hitting nothing (or another path).
fn path_from_required_string(raw: &str) -> Result<PathBuf, ApiError> {
    let path = native_path(raw);
    if raw.contains('\u{FFFD}') && fs::symlink_metadata(&path).is_err() {
        let ambiguous = path
            .file_name()
            .zip(path.parent())
            .is_some_and(|(name, parent)| {
                fs::read_dir(parent).is_ok_and(|entries| {
                    entries.filter_map(Result::ok).any(|entry| {
                        entry.file_name().to_string_lossy() == name.to_string_lossy()
                    })
                })
            });
        if ambiguous {
            return Err(bad("Unsupported file name encoding"));
        }
    }
    Ok(path)
}

async fn blocking<T, F>(work: F) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, ApiError> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| err(e.to_string()))?
}

fn timestamp(time: io::Result<SystemTime>) -> f64 {
    time.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Birth time as a timestamp, or None when the filesystem cannot report one.
fn created_timestamp(time: io::Result<SystemTime>) -> Option<f64> {
    time.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .filter(|t| *t > 0.0)
}

pub fn list_directory(path: &Path) -> io::Result<Value> {
    if !path.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "Not a directory",
        ));
    }
    let mut items = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if let Ok(meta) = entry.metadata() {
            // DirEntry metadata describes the link itself on Unix. Preserve
            // symlinks in the list while classifying their actual targets for
            // the browser's open/download actions.
            let target = meta
                .file_type()
                .is_symlink()
                .then(|| fs::metadata(entry.path()).ok())
                .flatten();
            let kind = target.as_ref().unwrap_or(&meta);
            let modified = timestamp(kind.modified());
            // Non-UTF-8 names are shown lossily so the browser has something to
            // render, but raw_supported tells the client the displayed text no
            // longer addresses the real entry.
            let name = entry.file_name();
            let raw_supported = name.to_str().is_some();
            items.push(
                json!({"name":name.to_string_lossy(),"raw_supported":raw_supported,
                "is_dir":kind.is_dir(),"is_file":kind.is_file(),
                "size":if kind.is_dir(){0}else{kind.len()},"modified":modified,"mtime":modified}),
            );
        }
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
    Ok(json!({"path":path.to_string_lossy(),"items":items}))
}

async fn files_list(Json(data): Json<Value>) -> Result<Json<Value>, ApiError> {
    let path = native_path(data["path"].as_str().unwrap_or(DEFAULT_PATH));
    blocking(move || {
        let path = fs::canonicalize(path)?;
        let mut result = list_directory(&path)?;
        result["path"] = json!(client_path(&path));
        Ok(Json(result))
    })
    .await
}

fn picker_path(data: &Value) -> Result<PathBuf, ApiError> {
    let raw = required(data, "path")?;
    if raw.len() > 32 * 1024 || raw.contains('\0') {
        return Err(bad("Invalid path"));
    }
    Ok(native_path(raw))
}

/// Create one child without replacing an existing file, folder or symlink.
async fn files_create(Json(data): Json<Value>) -> Result<Json<Value>, ApiError> {
    let parent = picker_path(&data)?;
    let name = data["name"]
        .as_str()
        .filter(|name| name.len() <= 32 * 1024)
        .ok_or_else(|| bad("Invalid filename"))?
        .to_owned();
    safe_child(&parent, &name)?;
    let directory = match data["kind"].as_str() {
        Some("file") => false,
        Some("directory") => true,
        _ => return Err(bad("Invalid create kind")),
    };
    blocking(move || {
        let parent = fs::canonicalize(parent)?;
        if !fs::metadata(&parent)?.is_dir() {
            return Err(bad("Destination is not a folder"));
        }
        let path = safe_child(&parent, &name)?;
        if directory {
            fs::create_dir(&path)?;
        } else {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)?;
        }
        Ok(Json(json!({"status":"ok","path":client_path(&path)})))
    })
    .await
}

/// Revalidate a picker selection without reading file contents or walking a folder.
async fn files_pick(Json(data): Json<Value>) -> Result<Json<Value>, ApiError> {
    let path = picker_path(&data)?;
    let mode = match data.get("mode") {
        None => "any",
        Some(Value::String(mode)) if matches!(mode.as_str(), "file" | "directory" | "any") => {
            mode.as_str()
        }
        _ => return Err(bad("Invalid picker mode")),
    }
    .to_owned();
    blocking(move || {
        let path = fs::canonicalize(path)?;
        let metadata = fs::metadata(&path)?;
        let directory = metadata.is_dir();
        if !directory && !metadata.is_file() {
            return Err(bad("Select a regular file or folder"));
        }
        if (mode == "file" && directory) || (mode == "directory" && !directory) {
            return Err(bad("Selection does not match picker mode"));
        }
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy();
        Ok(Json(
            json!({"path":client_path(&path),"name":name,"isDirectory":directory}),
        ))
    })
    .await
}

// Generated from Unicode 16.0.0 canonical decompositions for Latin-1 Supplement,
// Latin Extended-A/B and Latin Extended Additional (Vietnamese). Sorted by composed code point.
#[rustfmt::skip]
static NFC_DECOMPOSITIONS: &[(char, &str)] = &[
    ('\u{c0}', "A\u{300}"), ('\u{c1}', "A\u{301}"), ('\u{c2}', "A\u{302}"), ('\u{c3}', "A\u{303}"),
    ('\u{c4}', "A\u{308}"), ('\u{c5}', "A\u{30a}"), ('\u{c7}', "C\u{327}"), ('\u{c8}', "E\u{300}"),
    ('\u{c9}', "E\u{301}"), ('\u{ca}', "E\u{302}"), ('\u{cb}', "E\u{308}"), ('\u{cc}', "I\u{300}"),
    ('\u{cd}', "I\u{301}"), ('\u{ce}', "I\u{302}"), ('\u{cf}', "I\u{308}"), ('\u{d1}', "N\u{303}"),
    ('\u{d2}', "O\u{300}"), ('\u{d3}', "O\u{301}"), ('\u{d4}', "O\u{302}"), ('\u{d5}', "O\u{303}"),
    ('\u{d6}', "O\u{308}"), ('\u{d9}', "U\u{300}"), ('\u{da}', "U\u{301}"), ('\u{db}', "U\u{302}"),
    ('\u{dc}', "U\u{308}"), ('\u{dd}', "Y\u{301}"), ('\u{e0}', "a\u{300}"), ('\u{e1}', "a\u{301}"),
    ('\u{e2}', "a\u{302}"), ('\u{e3}', "a\u{303}"), ('\u{e4}', "a\u{308}"), ('\u{e5}', "a\u{30a}"),
    ('\u{e7}', "c\u{327}"), ('\u{e8}', "e\u{300}"), ('\u{e9}', "e\u{301}"), ('\u{ea}', "e\u{302}"),
    ('\u{eb}', "e\u{308}"), ('\u{ec}', "i\u{300}"), ('\u{ed}', "i\u{301}"), ('\u{ee}', "i\u{302}"),
    ('\u{ef}', "i\u{308}"), ('\u{f1}', "n\u{303}"), ('\u{f2}', "o\u{300}"), ('\u{f3}', "o\u{301}"),
    ('\u{f4}', "o\u{302}"), ('\u{f5}', "o\u{303}"), ('\u{f6}', "o\u{308}"), ('\u{f9}', "u\u{300}"),
    ('\u{fa}', "u\u{301}"), ('\u{fb}', "u\u{302}"), ('\u{fc}', "u\u{308}"), ('\u{fd}', "y\u{301}"),
    ('\u{ff}', "y\u{308}"), ('\u{100}', "A\u{304}"), ('\u{101}', "a\u{304}"), ('\u{102}', "A\u{306}"),
    ('\u{103}', "a\u{306}"), ('\u{104}', "A\u{328}"), ('\u{105}', "a\u{328}"), ('\u{106}', "C\u{301}"),
    ('\u{107}', "c\u{301}"), ('\u{108}', "C\u{302}"), ('\u{109}', "c\u{302}"), ('\u{10a}', "C\u{307}"),
    ('\u{10b}', "c\u{307}"), ('\u{10c}', "C\u{30c}"), ('\u{10d}', "c\u{30c}"), ('\u{10e}', "D\u{30c}"),
    ('\u{10f}', "d\u{30c}"), ('\u{112}', "E\u{304}"), ('\u{113}', "e\u{304}"), ('\u{114}', "E\u{306}"),
    ('\u{115}', "e\u{306}"), ('\u{116}', "E\u{307}"), ('\u{117}', "e\u{307}"), ('\u{118}', "E\u{328}"),
    ('\u{119}', "e\u{328}"), ('\u{11a}', "E\u{30c}"), ('\u{11b}', "e\u{30c}"), ('\u{11c}', "G\u{302}"),
    ('\u{11d}', "g\u{302}"), ('\u{11e}', "G\u{306}"), ('\u{11f}', "g\u{306}"), ('\u{120}', "G\u{307}"),
    ('\u{121}', "g\u{307}"), ('\u{122}', "G\u{327}"), ('\u{123}', "g\u{327}"), ('\u{124}', "H\u{302}"),
    ('\u{125}', "h\u{302}"), ('\u{128}', "I\u{303}"), ('\u{129}', "i\u{303}"), ('\u{12a}', "I\u{304}"),
    ('\u{12b}', "i\u{304}"), ('\u{12c}', "I\u{306}"), ('\u{12d}', "i\u{306}"), ('\u{12e}', "I\u{328}"),
    ('\u{12f}', "i\u{328}"), ('\u{130}', "I\u{307}"), ('\u{134}', "J\u{302}"), ('\u{135}', "j\u{302}"),
    ('\u{136}', "K\u{327}"), ('\u{137}', "k\u{327}"), ('\u{139}', "L\u{301}"), ('\u{13a}', "l\u{301}"),
    ('\u{13b}', "L\u{327}"), ('\u{13c}', "l\u{327}"), ('\u{13d}', "L\u{30c}"), ('\u{13e}', "l\u{30c}"),
    ('\u{143}', "N\u{301}"), ('\u{144}', "n\u{301}"), ('\u{145}', "N\u{327}"), ('\u{146}', "n\u{327}"),
    ('\u{147}', "N\u{30c}"), ('\u{148}', "n\u{30c}"), ('\u{14c}', "O\u{304}"), ('\u{14d}', "o\u{304}"),
    ('\u{14e}', "O\u{306}"), ('\u{14f}', "o\u{306}"), ('\u{150}', "O\u{30b}"), ('\u{151}', "o\u{30b}"),
    ('\u{154}', "R\u{301}"), ('\u{155}', "r\u{301}"), ('\u{156}', "R\u{327}"), ('\u{157}', "r\u{327}"),
    ('\u{158}', "R\u{30c}"), ('\u{159}', "r\u{30c}"), ('\u{15a}', "S\u{301}"), ('\u{15b}', "s\u{301}"),
    ('\u{15c}', "S\u{302}"), ('\u{15d}', "s\u{302}"), ('\u{15e}', "S\u{327}"), ('\u{15f}', "s\u{327}"),
    ('\u{160}', "S\u{30c}"), ('\u{161}', "s\u{30c}"), ('\u{162}', "T\u{327}"), ('\u{163}', "t\u{327}"),
    ('\u{164}', "T\u{30c}"), ('\u{165}', "t\u{30c}"), ('\u{168}', "U\u{303}"), ('\u{169}', "u\u{303}"),
    ('\u{16a}', "U\u{304}"), ('\u{16b}', "u\u{304}"), ('\u{16c}', "U\u{306}"), ('\u{16d}', "u\u{306}"),
    ('\u{16e}', "U\u{30a}"), ('\u{16f}', "u\u{30a}"), ('\u{170}', "U\u{30b}"), ('\u{171}', "u\u{30b}"),
    ('\u{172}', "U\u{328}"), ('\u{173}', "u\u{328}"), ('\u{174}', "W\u{302}"), ('\u{175}', "w\u{302}"),
    ('\u{176}', "Y\u{302}"), ('\u{177}', "y\u{302}"), ('\u{178}', "Y\u{308}"), ('\u{179}', "Z\u{301}"),
    ('\u{17a}', "z\u{301}"), ('\u{17b}', "Z\u{307}"), ('\u{17c}', "z\u{307}"), ('\u{17d}', "Z\u{30c}"),
    ('\u{17e}', "z\u{30c}"), ('\u{1a0}', "O\u{31b}"), ('\u{1a1}', "o\u{31b}"), ('\u{1af}', "U\u{31b}"),
    ('\u{1b0}', "u\u{31b}"), ('\u{1cd}', "A\u{30c}"), ('\u{1ce}', "a\u{30c}"), ('\u{1cf}', "I\u{30c}"),
    ('\u{1d0}', "i\u{30c}"), ('\u{1d1}', "O\u{30c}"), ('\u{1d2}', "o\u{30c}"), ('\u{1d3}', "U\u{30c}"),
    ('\u{1d4}', "u\u{30c}"), ('\u{1d5}', "U\u{308}\u{304}"), ('\u{1d6}', "u\u{308}\u{304}"), ('\u{1d7}', "U\u{308}\u{301}"),
    ('\u{1d8}', "u\u{308}\u{301}"), ('\u{1d9}', "U\u{308}\u{30c}"), ('\u{1da}', "u\u{308}\u{30c}"), ('\u{1db}', "U\u{308}\u{300}"),
    ('\u{1dc}', "u\u{308}\u{300}"), ('\u{1de}', "A\u{308}\u{304}"), ('\u{1df}', "a\u{308}\u{304}"), ('\u{1e0}', "A\u{307}\u{304}"),
    ('\u{1e1}', "a\u{307}\u{304}"), ('\u{1e2}', "\u{c6}\u{304}"), ('\u{1e3}', "\u{e6}\u{304}"), ('\u{1e6}', "G\u{30c}"),
    ('\u{1e7}', "g\u{30c}"), ('\u{1e8}', "K\u{30c}"), ('\u{1e9}', "k\u{30c}"), ('\u{1ea}', "O\u{328}"),
    ('\u{1eb}', "o\u{328}"), ('\u{1ec}', "O\u{328}\u{304}"), ('\u{1ed}', "o\u{328}\u{304}"), ('\u{1ee}', "\u{1b7}\u{30c}"),
    ('\u{1ef}', "\u{292}\u{30c}"), ('\u{1f0}', "j\u{30c}"), ('\u{1f4}', "G\u{301}"), ('\u{1f5}', "g\u{301}"),
    ('\u{1f8}', "N\u{300}"), ('\u{1f9}', "n\u{300}"), ('\u{1fa}', "A\u{30a}\u{301}"), ('\u{1fb}', "a\u{30a}\u{301}"),
    ('\u{1fc}', "\u{c6}\u{301}"), ('\u{1fd}', "\u{e6}\u{301}"), ('\u{1fe}', "\u{d8}\u{301}"), ('\u{1ff}', "\u{f8}\u{301}"),
    ('\u{200}', "A\u{30f}"), ('\u{201}', "a\u{30f}"), ('\u{202}', "A\u{311}"), ('\u{203}', "a\u{311}"),
    ('\u{204}', "E\u{30f}"), ('\u{205}', "e\u{30f}"), ('\u{206}', "E\u{311}"), ('\u{207}', "e\u{311}"),
    ('\u{208}', "I\u{30f}"), ('\u{209}', "i\u{30f}"), ('\u{20a}', "I\u{311}"), ('\u{20b}', "i\u{311}"),
    ('\u{20c}', "O\u{30f}"), ('\u{20d}', "o\u{30f}"), ('\u{20e}', "O\u{311}"), ('\u{20f}', "o\u{311}"),
    ('\u{210}', "R\u{30f}"), ('\u{211}', "r\u{30f}"), ('\u{212}', "R\u{311}"), ('\u{213}', "r\u{311}"),
    ('\u{214}', "U\u{30f}"), ('\u{215}', "u\u{30f}"), ('\u{216}', "U\u{311}"), ('\u{217}', "u\u{311}"),
    ('\u{218}', "S\u{326}"), ('\u{219}', "s\u{326}"), ('\u{21a}', "T\u{326}"), ('\u{21b}', "t\u{326}"),
    ('\u{21e}', "H\u{30c}"), ('\u{21f}', "h\u{30c}"), ('\u{226}', "A\u{307}"), ('\u{227}', "a\u{307}"),
    ('\u{228}', "E\u{327}"), ('\u{229}', "e\u{327}"), ('\u{22a}', "O\u{308}\u{304}"), ('\u{22b}', "o\u{308}\u{304}"),
    ('\u{22c}', "O\u{303}\u{304}"), ('\u{22d}', "o\u{303}\u{304}"), ('\u{22e}', "O\u{307}"), ('\u{22f}', "o\u{307}"),
    ('\u{230}', "O\u{307}\u{304}"), ('\u{231}', "o\u{307}\u{304}"), ('\u{232}', "Y\u{304}"), ('\u{233}', "y\u{304}"),
    ('\u{1e00}', "A\u{325}"), ('\u{1e01}', "a\u{325}"), ('\u{1e02}', "B\u{307}"), ('\u{1e03}', "b\u{307}"),
    ('\u{1e04}', "B\u{323}"), ('\u{1e05}', "b\u{323}"), ('\u{1e06}', "B\u{331}"), ('\u{1e07}', "b\u{331}"),
    ('\u{1e08}', "C\u{327}\u{301}"), ('\u{1e09}', "c\u{327}\u{301}"), ('\u{1e0a}', "D\u{307}"), ('\u{1e0b}', "d\u{307}"),
    ('\u{1e0c}', "D\u{323}"), ('\u{1e0d}', "d\u{323}"), ('\u{1e0e}', "D\u{331}"), ('\u{1e0f}', "d\u{331}"),
    ('\u{1e10}', "D\u{327}"), ('\u{1e11}', "d\u{327}"), ('\u{1e12}', "D\u{32d}"), ('\u{1e13}', "d\u{32d}"),
    ('\u{1e14}', "E\u{304}\u{300}"), ('\u{1e15}', "e\u{304}\u{300}"), ('\u{1e16}', "E\u{304}\u{301}"), ('\u{1e17}', "e\u{304}\u{301}"),
    ('\u{1e18}', "E\u{32d}"), ('\u{1e19}', "e\u{32d}"), ('\u{1e1a}', "E\u{330}"), ('\u{1e1b}', "e\u{330}"),
    ('\u{1e1c}', "E\u{327}\u{306}"), ('\u{1e1d}', "e\u{327}\u{306}"), ('\u{1e1e}', "F\u{307}"), ('\u{1e1f}', "f\u{307}"),
    ('\u{1e20}', "G\u{304}"), ('\u{1e21}', "g\u{304}"), ('\u{1e22}', "H\u{307}"), ('\u{1e23}', "h\u{307}"),
    ('\u{1e24}', "H\u{323}"), ('\u{1e25}', "h\u{323}"), ('\u{1e26}', "H\u{308}"), ('\u{1e27}', "h\u{308}"),
    ('\u{1e28}', "H\u{327}"), ('\u{1e29}', "h\u{327}"), ('\u{1e2a}', "H\u{32e}"), ('\u{1e2b}', "h\u{32e}"),
    ('\u{1e2c}', "I\u{330}"), ('\u{1e2d}', "i\u{330}"), ('\u{1e2e}', "I\u{308}\u{301}"), ('\u{1e2f}', "i\u{308}\u{301}"),
    ('\u{1e30}', "K\u{301}"), ('\u{1e31}', "k\u{301}"), ('\u{1e32}', "K\u{323}"), ('\u{1e33}', "k\u{323}"),
    ('\u{1e34}', "K\u{331}"), ('\u{1e35}', "k\u{331}"), ('\u{1e36}', "L\u{323}"), ('\u{1e37}', "l\u{323}"),
    ('\u{1e38}', "L\u{323}\u{304}"), ('\u{1e39}', "l\u{323}\u{304}"), ('\u{1e3a}', "L\u{331}"), ('\u{1e3b}', "l\u{331}"),
    ('\u{1e3c}', "L\u{32d}"), ('\u{1e3d}', "l\u{32d}"), ('\u{1e3e}', "M\u{301}"), ('\u{1e3f}', "m\u{301}"),
    ('\u{1e40}', "M\u{307}"), ('\u{1e41}', "m\u{307}"), ('\u{1e42}', "M\u{323}"), ('\u{1e43}', "m\u{323}"),
    ('\u{1e44}', "N\u{307}"), ('\u{1e45}', "n\u{307}"), ('\u{1e46}', "N\u{323}"), ('\u{1e47}', "n\u{323}"),
    ('\u{1e48}', "N\u{331}"), ('\u{1e49}', "n\u{331}"), ('\u{1e4a}', "N\u{32d}"), ('\u{1e4b}', "n\u{32d}"),
    ('\u{1e4c}', "O\u{303}\u{301}"), ('\u{1e4d}', "o\u{303}\u{301}"), ('\u{1e4e}', "O\u{303}\u{308}"), ('\u{1e4f}', "o\u{303}\u{308}"),
    ('\u{1e50}', "O\u{304}\u{300}"), ('\u{1e51}', "o\u{304}\u{300}"), ('\u{1e52}', "O\u{304}\u{301}"), ('\u{1e53}', "o\u{304}\u{301}"),
    ('\u{1e54}', "P\u{301}"), ('\u{1e55}', "p\u{301}"), ('\u{1e56}', "P\u{307}"), ('\u{1e57}', "p\u{307}"),
    ('\u{1e58}', "R\u{307}"), ('\u{1e59}', "r\u{307}"), ('\u{1e5a}', "R\u{323}"), ('\u{1e5b}', "r\u{323}"),
    ('\u{1e5c}', "R\u{323}\u{304}"), ('\u{1e5d}', "r\u{323}\u{304}"), ('\u{1e5e}', "R\u{331}"), ('\u{1e5f}', "r\u{331}"),
    ('\u{1e60}', "S\u{307}"), ('\u{1e61}', "s\u{307}"), ('\u{1e62}', "S\u{323}"), ('\u{1e63}', "s\u{323}"),
    ('\u{1e64}', "S\u{301}\u{307}"), ('\u{1e65}', "s\u{301}\u{307}"), ('\u{1e66}', "S\u{30c}\u{307}"), ('\u{1e67}', "s\u{30c}\u{307}"),
    ('\u{1e68}', "S\u{323}\u{307}"), ('\u{1e69}', "s\u{323}\u{307}"), ('\u{1e6a}', "T\u{307}"), ('\u{1e6b}', "t\u{307}"),
    ('\u{1e6c}', "T\u{323}"), ('\u{1e6d}', "t\u{323}"), ('\u{1e6e}', "T\u{331}"), ('\u{1e6f}', "t\u{331}"),
    ('\u{1e70}', "T\u{32d}"), ('\u{1e71}', "t\u{32d}"), ('\u{1e72}', "U\u{324}"), ('\u{1e73}', "u\u{324}"),
    ('\u{1e74}', "U\u{330}"), ('\u{1e75}', "u\u{330}"), ('\u{1e76}', "U\u{32d}"), ('\u{1e77}', "u\u{32d}"),
    ('\u{1e78}', "U\u{303}\u{301}"), ('\u{1e79}', "u\u{303}\u{301}"), ('\u{1e7a}', "U\u{304}\u{308}"), ('\u{1e7b}', "u\u{304}\u{308}"),
    ('\u{1e7c}', "V\u{303}"), ('\u{1e7d}', "v\u{303}"), ('\u{1e7e}', "V\u{323}"), ('\u{1e7f}', "v\u{323}"),
    ('\u{1e80}', "W\u{300}"), ('\u{1e81}', "w\u{300}"), ('\u{1e82}', "W\u{301}"), ('\u{1e83}', "w\u{301}"),
    ('\u{1e84}', "W\u{308}"), ('\u{1e85}', "w\u{308}"), ('\u{1e86}', "W\u{307}"), ('\u{1e87}', "w\u{307}"),
    ('\u{1e88}', "W\u{323}"), ('\u{1e89}', "w\u{323}"), ('\u{1e8a}', "X\u{307}"), ('\u{1e8b}', "x\u{307}"),
    ('\u{1e8c}', "X\u{308}"), ('\u{1e8d}', "x\u{308}"), ('\u{1e8e}', "Y\u{307}"), ('\u{1e8f}', "y\u{307}"),
    ('\u{1e90}', "Z\u{302}"), ('\u{1e91}', "z\u{302}"), ('\u{1e92}', "Z\u{323}"), ('\u{1e93}', "z\u{323}"),
    ('\u{1e94}', "Z\u{331}"), ('\u{1e95}', "z\u{331}"), ('\u{1e96}', "h\u{331}"), ('\u{1e97}', "t\u{308}"),
    ('\u{1e98}', "w\u{30a}"), ('\u{1e99}', "y\u{30a}"), ('\u{1e9b}', "\u{17f}\u{307}"), ('\u{1ea0}', "A\u{323}"),
    ('\u{1ea1}', "a\u{323}"), ('\u{1ea2}', "A\u{309}"), ('\u{1ea3}', "a\u{309}"), ('\u{1ea4}', "A\u{302}\u{301}"),
    ('\u{1ea5}', "a\u{302}\u{301}"), ('\u{1ea6}', "A\u{302}\u{300}"), ('\u{1ea7}', "a\u{302}\u{300}"), ('\u{1ea8}', "A\u{302}\u{309}"),
    ('\u{1ea9}', "a\u{302}\u{309}"), ('\u{1eaa}', "A\u{302}\u{303}"), ('\u{1eab}', "a\u{302}\u{303}"), ('\u{1eac}', "A\u{323}\u{302}"),
    ('\u{1ead}', "a\u{323}\u{302}"), ('\u{1eae}', "A\u{306}\u{301}"), ('\u{1eaf}', "a\u{306}\u{301}"), ('\u{1eb0}', "A\u{306}\u{300}"),
    ('\u{1eb1}', "a\u{306}\u{300}"), ('\u{1eb2}', "A\u{306}\u{309}"), ('\u{1eb3}', "a\u{306}\u{309}"), ('\u{1eb4}', "A\u{306}\u{303}"),
    ('\u{1eb5}', "a\u{306}\u{303}"), ('\u{1eb6}', "A\u{323}\u{306}"), ('\u{1eb7}', "a\u{323}\u{306}"), ('\u{1eb8}', "E\u{323}"),
    ('\u{1eb9}', "e\u{323}"), ('\u{1eba}', "E\u{309}"), ('\u{1ebb}', "e\u{309}"), ('\u{1ebc}', "E\u{303}"),
    ('\u{1ebd}', "e\u{303}"), ('\u{1ebe}', "E\u{302}\u{301}"), ('\u{1ebf}', "e\u{302}\u{301}"), ('\u{1ec0}', "E\u{302}\u{300}"),
    ('\u{1ec1}', "e\u{302}\u{300}"), ('\u{1ec2}', "E\u{302}\u{309}"), ('\u{1ec3}', "e\u{302}\u{309}"), ('\u{1ec4}', "E\u{302}\u{303}"),
    ('\u{1ec5}', "e\u{302}\u{303}"), ('\u{1ec6}', "E\u{323}\u{302}"), ('\u{1ec7}', "e\u{323}\u{302}"), ('\u{1ec8}', "I\u{309}"),
    ('\u{1ec9}', "i\u{309}"), ('\u{1eca}', "I\u{323}"), ('\u{1ecb}', "i\u{323}"), ('\u{1ecc}', "O\u{323}"),
    ('\u{1ecd}', "o\u{323}"), ('\u{1ece}', "O\u{309}"), ('\u{1ecf}', "o\u{309}"), ('\u{1ed0}', "O\u{302}\u{301}"),
    ('\u{1ed1}', "o\u{302}\u{301}"), ('\u{1ed2}', "O\u{302}\u{300}"), ('\u{1ed3}', "o\u{302}\u{300}"), ('\u{1ed4}', "O\u{302}\u{309}"),
    ('\u{1ed5}', "o\u{302}\u{309}"), ('\u{1ed6}', "O\u{302}\u{303}"), ('\u{1ed7}', "o\u{302}\u{303}"), ('\u{1ed8}', "O\u{323}\u{302}"),
    ('\u{1ed9}', "o\u{323}\u{302}"), ('\u{1eda}', "O\u{31b}\u{301}"), ('\u{1edb}', "o\u{31b}\u{301}"), ('\u{1edc}', "O\u{31b}\u{300}"),
    ('\u{1edd}', "o\u{31b}\u{300}"), ('\u{1ede}', "O\u{31b}\u{309}"), ('\u{1edf}', "o\u{31b}\u{309}"), ('\u{1ee0}', "O\u{31b}\u{303}"),
    ('\u{1ee1}', "o\u{31b}\u{303}"), ('\u{1ee2}', "O\u{31b}\u{323}"), ('\u{1ee3}', "o\u{31b}\u{323}"), ('\u{1ee4}', "U\u{323}"),
    ('\u{1ee5}', "u\u{323}"), ('\u{1ee6}', "U\u{309}"), ('\u{1ee7}', "u\u{309}"), ('\u{1ee8}', "U\u{31b}\u{301}"),
    ('\u{1ee9}', "u\u{31b}\u{301}"), ('\u{1eea}', "U\u{31b}\u{300}"), ('\u{1eeb}', "u\u{31b}\u{300}"), ('\u{1eec}', "U\u{31b}\u{309}"),
    ('\u{1eed}', "u\u{31b}\u{309}"), ('\u{1eee}', "U\u{31b}\u{303}"), ('\u{1eef}', "u\u{31b}\u{303}"), ('\u{1ef0}', "U\u{31b}\u{323}"),
    ('\u{1ef1}', "u\u{31b}\u{323}"), ('\u{1ef2}', "Y\u{300}"), ('\u{1ef3}', "y\u{300}"), ('\u{1ef4}', "Y\u{323}"),
    ('\u{1ef5}', "y\u{323}"), ('\u{1ef6}', "Y\u{309}"), ('\u{1ef7}', "y\u{309}"), ('\u{1ef8}', "Y\u{303}"),
    ('\u{1ef9}', "y\u{303}"),
];
// Canonical combining classes (U+0300..U+036F); other marks are treated as starters.
#[rustfmt::skip]
static COMBINING_CLASSES: &[(u32, u32, u8)] = &[
    (0x300, 0x314, 230), (0x315, 0x315, 232), (0x316, 0x319, 220), (0x31a, 0x31a, 232), (0x31b, 0x31b, 216),
    (0x31c, 0x320, 220), (0x321, 0x322, 202), (0x323, 0x326, 220), (0x327, 0x328, 202), (0x329, 0x333, 220),
    (0x334, 0x338, 1), (0x339, 0x33c, 220), (0x33d, 0x344, 230), (0x345, 0x345, 240), (0x346, 0x346, 230),
    (0x347, 0x349, 220), (0x34a, 0x34c, 230), (0x34d, 0x34e, 220), (0x350, 0x352, 230), (0x353, 0x356, 220),
    (0x357, 0x357, 230), (0x358, 0x358, 232), (0x359, 0x35a, 220), (0x35b, 0x35b, 230), (0x35c, 0x35c, 233),
    (0x35d, 0x35e, 234), (0x35f, 0x35f, 233), (0x360, 0x361, 234), (0x362, 0x362, 233), (0x363, 0x36f, 230),
];

const SEARCH_MAX_DEPTH: usize = 8;
const SEARCH_MAX_ENTRIES: usize = 5000;

/// Decompose a character into its canonical NFD form using the embedded table.
/// Characters outside the Latin/Vietnamese ranges are returned unchanged.
fn nfd_char(ch: char) -> Vec<char> {
    match NFC_DECOMPOSITIONS.binary_search_by_key(&ch, |(composed, _)| *composed) {
        Ok(index) => NFC_DECOMPOSITIONS[index].1.chars().collect(),
        Err(_) => vec![ch],
    }
}

fn combining_class(ch: char) -> u8 {
    let code = ch as u32;
    COMBINING_CLASSES
        .iter()
        .find(|(start, end, _)| (*start..=*end).contains(&code))
        .map(|(_, _, class)| *class)
        .unwrap_or(0)
}

/// Normalize to NFC. This table covers Latin-1 Supplement, Latin Extended-A/B and
/// Latin Extended Additional (the Vietnamese range); other scripts are left as-is.
fn nfc(text: &str) -> String {
    let mut decomposed = Vec::with_capacity(text.len());
    for ch in text.chars() {
        decomposed.extend(nfd_char(ch));
    }
    // Stable canonical ordering of combining marks within each starter sequence.
    let mut index = 0;
    while index < decomposed.len() {
        if combining_class(decomposed[index]) == 0 {
            index += 1;
            continue;
        }
        let start = index;
        while index < decomposed.len() && combining_class(decomposed[index]) != 0 {
            index += 1;
        }
        decomposed[start..index].sort_by_key(|ch| combining_class(*ch));
    }
    let mut output = String::with_capacity(text.len());
    let mut index = 0;
    while index < decomposed.len() {
        let starter = decomposed[index];
        output.push(starter);
        // Full decomposition of the current starter so multi-mark compositions
        // (base + tone + shape, as in Vietnamese) can still be found.
        let mut current = nfd_char(starter);
        index += 1;
        while index < decomposed.len() && combining_class(decomposed[index]) != 0 {
            let mark = decomposed[index];
            let mut candidate = current.clone();
            candidate.push(mark);
            let composed = NFC_DECOMPOSITIONS
                .iter()
                .find(|(_, decomposition)| decomposition.chars().eq(candidate.iter().copied()))
                .map(|(composed, _)| *composed);
            match composed {
                Some(composed) => {
                    output.pop();
                    output.push(composed);
                    current = candidate;
                }
                None => output.push(mark),
            }
            index += 1;
        }
    }
    output
}

/// Case-insensitive, NFC-normalized substring match so a composed filename and a
/// decomposed keyword (or the reverse) still match.
fn name_matches(name: &str, keyword: &str) -> bool {
    nfc(name).to_lowercase().contains(&nfc(keyword).to_lowercase())
}

fn search_tree(root: &Path, keyword: &str) -> Value {
    let mut items = Vec::new();
    let mut truncated = false;
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children = Vec::new();
        for entry in entries.flatten() {
            if items.len() >= SEARCH_MAX_ENTRIES {
                truncated = true;
                break;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let matches = keyword.is_empty() || name_matches(&name, keyword);
            let is_real_dir = meta_is_real_dir(&entry);
            if matches && let Ok(meta) = entry.metadata() {
                let target = meta
                    .file_type()
                    .is_symlink()
                    .then(|| fs::metadata(entry.path()).ok())
                    .flatten();
                let kind = target.as_ref().unwrap_or(&meta);
                let modified = timestamp(kind.modified());
                items.push(json!({"name":name,"is_dir":kind.is_dir(),"is_file":kind.is_file(),
                    "size":if kind.is_dir(){0}else{kind.len()},"modified":modified,"mtime":modified,
                    "path":client_path(&entry.path())}));
            }
            // Follow only real directories (DirEntry metadata does not follow links)
            // and never descend past the depth cap, so link loops cannot spin forever.
            if depth < SEARCH_MAX_DEPTH && is_real_dir {
                children.push(entry.path());
            }
        }
        children.sort();
        children.reverse();
        stack.extend(children.into_iter().map(|child| (child, depth + 1)));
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
    json!({"items":items,"truncated":truncated,"limit":SEARCH_MAX_ENTRIES,"max_depth":SEARCH_MAX_DEPTH})
}

fn meta_is_real_dir(entry: &fs::DirEntry) -> bool {
    entry
        .file_type()
        .map(|kind| kind.is_dir())
        .unwrap_or(false)
}

async fn files_search(Json(data): Json<Value>) -> Result<Json<Value>, ApiError> {
    let path = native_path(data["path"].as_str().unwrap_or(DEFAULT_PATH));
    let keyword = data["keyword"].as_str().unwrap_or("").trim().to_owned();
    blocking(move || {
        let path = fs::canonicalize(path)?;
        if !path.is_dir() {
            return Err(bad("Not a directory"));
        }
        let mut result = search_tree(&path, &keyword);
        result["path"] = json!(client_path(&path));
        Ok(Json(result))
    })
    .await
}

fn disk_space(path: &Path) -> (u64, u64) {
    let absolute = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let disks = sysinfo::Disks::new_with_refreshed_list();
    disks
        .iter()
        .filter(|disk| absolute.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().as_os_str().len())
        .map(|disk| (disk.total_space(), disk.available_space()))
        .unwrap_or((0, 0))
}

fn browsable_drive(path: &Path) -> bool {
    // Linux bind mounts can point at files (for example Docker's hostname and
    // resolv.conf). Existence alone does not make a mount a usable drive.
    if !fs::metadata(path).is_ok_and(|meta| meta.is_dir()) || fs::read_dir(path).is_err() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        // read_dir only needs read permission, but opening entries also needs
        // directory search permission. Test the server's actual identity.
        std::ffi::CString::new(path.as_os_str().as_bytes())
            .ok()
            .is_some_and(|p| unsafe { libc::access(p.as_ptr(), libc::R_OK | libc::X_OK) == 0 })
    }
    #[cfg(not(unix))]
    true
}

async fn files_drives() -> Result<Json<Value>, ApiError> {
    blocking(|| {
        let disks = sysinfo::Disks::new_with_refreshed_list();
        let mut drives = BTreeMap::new();
        for disk in disks.iter() {
            if !browsable_drive(disk.mount_point()) { continue; }
            let path = client_path(disk.mount_point());
            drives.insert(path.clone(), json!({"path":path,"name":path,"total":disk.total_space(),"free":disk.available_space()}));
        }
        #[cfg(not(windows))]
        if !drives.contains_key("/") && browsable_drive(Path::new("/")) {
            let (total, free) = disk_space(Path::new("/"));
            drives.insert("/".into(), json!({"path":"/","name":"/","total":total,"free":free}));
        }
        Ok(Json(json!({"drives":drives.into_values().collect::<Vec<_>>(),"default_path":DEFAULT_PATH,"path_separator":std::path::MAIN_SEPARATOR.to_string()})))
    }).await
}

#[derive(Deserialize)]
struct DownloadQuery {
    path: String,
}

async fn files_download(
    Query(query): Query<DownloadQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    download_with_range(
        native_path(&query.path),
        headers.get(header::RANGE).and_then(|h| h.to_str().ok()),
    )
    .await
}

/// Avoid Win32 aliases and device handles when creating a path component.
#[cfg(any(windows, test))]
fn valid_windows_component(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|c| c.is_control() || "/\\:*?\"<>|".contains(c))
    {
        return false;
    }
    // DOS device names remain devices even with an extension; Windows also
    // recognizes the superscript digit aliases COM¹/²/³ and LPT¹/²/³.
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

/// A single new name, never a path. Used by both file and module endpoints.
pub fn safe_child(base: &Path, name: &str) -> Result<PathBuf, ApiError> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
        return Err(bad("Invalid filename"));
    }
    #[cfg(windows)]
    if !valid_windows_component(name) {
        return Err(bad("Invalid filename"));
    }
    Ok(base.join(name))
}

struct TempUpload(PathBuf);
impl Drop for TempUpload {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn stalled() -> ApiError {
    ApiError(
        StatusCode::REQUEST_TIMEOUT,
        "Upload timed out while the client was not sending data".into(),
    )
}

/// Read the next multipart chunk with an idle timeout, so a slow or silent
/// client cannot keep the request (and its connection permit) alive forever.
async fn next_chunk(
    deadline: tokio::time::Instant,
    field: &mut axum::extract::multipart::Field<'_>,
) -> Result<Option<axum::body::Bytes>, ApiError> {
    let idle = tokio::time::timeout_at(deadline.min(tokio::time::Instant::now() + UPLOAD_IDLE), field.chunk());
    match idle.await {
        Ok(chunk) => chunk.map_err(|e| bad(e.to_string())),
        Err(_) => Err(stalled()),
    }
}

async fn next_field(
    deadline: tokio::time::Instant,
    multipart: &mut axum::extract::Multipart,
) -> Result<Option<axum::extract::multipart::Field<'_>>, ApiError> {
    let idle = tokio::time::timeout_at(deadline.min(tokio::time::Instant::now() + UPLOAD_IDLE), multipart.next_field());
    match idle.await {
        Ok(field) => field.map_err(|e| bad(e.to_string())),
        Err(_) => Err(stalled()),
    }
}

/// Reject an upload as soon as a streamed chunk pushes it past a cap. Called
/// while writing each chunk, so an oversized request never reaches disk in full.
fn upload_limit(file_size: u64, total_size: u64) -> Result<(), ApiError> {
    let too_large = |limit: u64, scope: &str| {
        ApiError(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "Upload too large: {scope} may be at most {} MiB",
                limit / (1024 * 1024)
            ),
        )
    };
    if file_size > MAX_UPLOAD_FILE {
        return Err(too_large(MAX_UPLOAD_FILE, "each file"));
    }
    if total_size > MAX_UPLOAD_TOTAL {
        return Err(too_large(MAX_UPLOAD_TOTAL, "the whole request"));
    }
    Ok(())
}

/// Reject an upload destination before any part is staged. Uploads always
/// target an existing folder; a missing path is a client error, not a root.
async fn validate_upload_destination(path: &Path) -> Result<(), ApiError> {
    match tokio::fs::metadata(path).await {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(bad("Destination is not a folder")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Err(bad("Destination folder does not exist"))
        }
        Err(error) => Err(error.into()),
    }
}

async fn files_upload(
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> Result<Json<Value>, ApiError> {
    tokio::fs::create_dir_all(&state.files.upload_dir).await?;
    let deadline = tokio::time::Instant::now() + UPLOAD_TOTAL_TIME;
    let mut dest: Option<PathBuf> = None;
    let mut pending = Vec::new();
    let mut total = 0u64;
    // On an early return, pending staged files are removed by TempUpload's Drop.
    while let Some(mut field) = next_field(deadline, &mut multipart).await? {
        match field.name().unwrap_or("") {
            "path" => {
                let mut bytes = Vec::new();
                while let Some(chunk) = next_chunk(deadline, &mut field).await? {
                    if bytes.len() + chunk.len() > 32 * 1024 {
                        return Err(bad("Path is too long"));
                    }
                    bytes.extend_from_slice(&chunk);
                }
                let path = native_path(std::str::from_utf8(&bytes).map_err(|e| bad(e.to_string()))?);
                // The browser sends the path before the files, so a bad
                // destination is rejected before any upload part is staged.
                validate_upload_destination(&path).await?;
                dest = Some(path);
            }
            "files" => {
                let name = field.file_name().unwrap_or("").to_string();
                // Browsers send an empty part for an empty file input. Skip it
                // instead of failing the whole upload, but still drain and
                // account for its body so it cannot bypass the request cap.
                if name.is_empty() {
                    while let Some(chunk) = next_chunk(deadline, &mut field).await? {
                        total = total.saturating_add(chunk.len() as u64);
                        upload_limit(0, total)?;
                    }
                    continue;
                }
                if pending.len() >= 1024 {
                    return Err(bad("Too many files in one upload"));
                }
                safe_child(Path::new("."), &name)?;
                let temp = TempUpload(state.files.upload_dir.join(crate::random_id()));
                let mut file = tokio::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&temp.0)
                    .await?;
                let mut size = 0u64;
                while let Some(chunk) = next_chunk(deadline, &mut field).await? {
                    size = size.saturating_add(chunk.len() as u64);
                    total = total.saturating_add(chunk.len() as u64);
                    upload_limit(size, total)?;
                    file.write_all(&chunk).await?;
                }
                file.flush().await?;
                drop(file);
                pending.push((name, temp));
            }
            _ => {}
        }
    }
    if pending.is_empty() {
        return Err(bad("No files"));
    }
    // The destination is mandatory: never fall back to the filesystem root.
    let dest = dest.ok_or_else(|| bad("Destination path is required"))?;
    // A multipart body may order files before the path field; revalidate the
    // destination before installing anything.
    validate_upload_destination(&dest).await?;
    let mut uploaded = Vec::new();
    let mut errors = Vec::new();
    for (name, temp) in pending {
        let target = safe_child(&dest, &name)?;
        let result = async {
            // Stage on the destination filesystem, then atomically replace the requested name.
            // Overwrite policy: a same-named destination entry is replaced, because the UI
            // uploads into the folder being viewed and the user chose those files.
            let stage = TempUpload(dest.join(format!(".winmng-upload-{}", crate::random_id())));
            let mut source = tokio::fs::File::open(&temp.0).await?;
            let mut output = tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&stage.0)
                .await?;
            tokio::io::copy(&mut source, &mut output).await?;
            output.flush().await?;
            drop(output);
            tokio::fs::rename(&stage.0, &target).await
        }
        .await;
        match result {
            Ok(()) => uploaded.push(name),
            Err(e) => errors.push(e.to_string()),
        }
    }
    if errors.is_empty() {
        Ok(Json(json!({"uploaded":uploaded})))
    } else {
        Ok(Json(json!({"uploaded":uploaded,"error":errors.join("; ")})))
    }
}

pub fn remove_path(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() && !meta.file_type().is_symlink() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

fn paths_from(data: &Value, key: &str) -> Result<Vec<PathBuf>, ApiError> {
    let paths = data[key]
        .as_array()
        .ok_or_else(|| bad(format!("{key} must be an array")))?;
    if paths.is_empty() {
        return Err(bad(format!("{key} is required")));
    }
    paths
        .iter()
        .map(|p| {
            p.as_str()
                .filter(|p| !p.trim().is_empty())
                .map(native_path)
                .ok_or_else(|| bad("Invalid path"))
        })
        .collect()
}

/// Reject deleting a filesystem root or the app data directory itself.
fn removable(path: &Path, data_root: &Path) -> Result<(), ApiError> {
    let absolute = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if path.parent().is_none() || absolute.parent().is_none() {
        return Err(bad("Cannot delete a filesystem root"));
    }
    if absolute == data_root || data_root.starts_with(&absolute) {
        return Err(bad("Cannot delete the application data folder"));
    }
    Ok(())
}

async fn files_delete(
    State(state): State<AppState>,
    Json(data): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let paths = paths_from(&data, "paths")?;
    let data_root = fs::canonicalize(&state.root).unwrap_or_else(|_| state.root.clone());
    blocking(move || {
        for path in &paths {
            removable(path, &data_root)?;
        }
        for path in paths {
            remove_path(&path)?;
        }
        Ok(Json(json!({"status":"ok"})))
    })
    .await
}

async fn files_rename(Json(data): Json<Value>) -> Result<Json<Value>, ApiError> {
    let path = json_path(&data, "old_path")?;
    let new_path = safe_child(
        path.parent().unwrap_or_else(|| Path::new(".")),
        required(&data, "new_name")?.trim(),
    )?;
    // A rename must never silently replace the destination; the client has to
    // delete or rename it first.
    if new_path != path
        && tokio::fs::symlink_metadata(&new_path).await.is_ok()
    {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "A file or folder with that name already exists".into(),
        ));
    }
    tokio::fs::rename(path, &new_path).await?;
    Ok(Json(
        json!({"status":"ok","new_path":client_path(&new_path)}),
    ))
}

fn folder_size(path: &Path) -> io::Result<u64> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Ok(0);
    }
    if !meta.is_dir() {
        return Ok(meta.len());
    }
    let mut total = 0u64;
    let mut dirs = vec![path.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let meta = fs::symlink_metadata(entry.path())?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                dirs.push(entry.path());
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    Ok(total)
}

#[cfg(unix)]
fn permissions(path: &Path, meta: &fs::Metadata) -> Value {
    use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};
    let mode = meta.permissions().mode();
    let mut description = String::from(if meta.is_dir() { "d" } else { "-" });
    for shift in [6, 3, 0] {
        for (bit, letter) in [(4, 'r'), (2, 'w'), (1, 'x')] {
            description.push(if (mode >> shift) & bit != 0 {
                letter
            } else {
                '-'
            });
        }
    }
    let access = |flag| {
        std::ffi::CString::new(path.as_os_str().as_bytes())
            .ok()
            .is_some_and(|p| unsafe { libc::access(p.as_ptr(), flag) == 0 })
    };
    json!({"read":access(libc::R_OK),"write":access(libc::W_OK),"execute":access(libc::X_OK),"mode":description})
}
#[cfg(not(unix))]
fn permissions(_path: &Path, meta: &fs::Metadata) -> Value {
    json!({"read":true,"write":!meta.permissions().readonly(),"execute":true,"mode":if meta.permissions().readonly(){"r--r--r--"}else{"rw-rw-rw-"}})
}

async fn files_properties(Json(data): Json<Value>) -> Result<Json<Value>, ApiError> {
    let path = json_path(&data, "path")?;
    blocking(move || {
        // Describe the entry itself with lstat semantics so a symlink is not
        // silently reported as its target; target details go in separate fields.
        let meta = fs::symlink_metadata(&path)?;
        let is_symlink = meta.file_type().is_symlink();
        let target = is_symlink.then(|| fs::metadata(&path).ok()).flatten();
        let (total, free) = disk_space(&path);
        let permissions = permissions(&path, &meta);
        let mut properties = json!({
            "path":client_path(&path),"name":path.file_name().unwrap_or(path.as_os_str()).to_string_lossy(),
            "is_dir":meta.is_dir(),"is_file":meta.is_file(),"is_symlink":is_symlink,
            "size":if is_symlink { meta.len() } else { folder_size(&path)? },
            "modified":timestamp(meta.modified()),"readonly":!permissions["write"].as_bool().unwrap_or(false),
            "permissions":permissions,"disk":{"free":free,"total":total}
        });
        if is_symlink {
            properties["link_target"] = json!(
                fs::read_link(&path)
                    .map(|target| target.to_string_lossy().into_owned())
                    .unwrap_or_default()
            );
            properties["target"] = match &target {
                Some(target) => json!({
                    "exists": true,
                    "path": fs::canonicalize(&path).map(|path| client_path(&path)).unwrap_or_default(),
                    "is_dir": target.is_dir(), "is_file": target.is_file(),
                    "size": if target.is_dir() { folder_size(&path).unwrap_or(0) } else { target.len() },
                    "modified": timestamp(target.modified()),
                }),
                None => json!({"exists": false}),
            };
        }
        // Many Linux filesystems have no birth time; the UI checks the key's
        // presence, so omit it rather than sending an epoch timestamp.
        if let Some(created) = created_timestamp(meta.created()) {
            properties["created"] = json!(created);
        }
        Ok(Json(json!({"status":"ok","properties":properties})))
    }).await
}

async fn files_read(Json(data): Json<Value>) -> Result<Json<Value>, ApiError> {
    let path = json_path(&data, "path")?;
    let limit = data["max_bytes"]
        .as_u64()
        .unwrap_or(4 * 1024 * 1024)
        .min(EDIT_LIMIT);
    let mut file = open_regular_file(&path).await?;
    let meta = file.metadata().await?;
    if meta.len() > limit {
        return Err(ApiError(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("File exceeds editor limit ({limit} bytes)"),
        ));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    (&mut file).take(limit + 1).read_to_end(&mut bytes).await?;
    if bytes.len() as u64 > limit {
        return Err(ApiError(
            StatusCode::PAYLOAD_TOO_LARGE,
            "File grew beyond editor limit".into(),
        ));
    }
    // The editor round-trips this text on save, so binary data must never be
    // decoded lossily: that would silently rewrite the file on the next save.
    let content = String::from_utf8(bytes).map_err(|_| {
        ApiError(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "File is not valid UTF-8 text".into(),
        )
    })?;
    Ok(Json(json!({"content":content,"size":content.len()})))
}

async fn files_write(Json(data): Json<Value>) -> Result<Json<Value>, ApiError> {
    let mut path = json_path(&data, "path")?;
    let content = data["content"].as_str().unwrap_or("");
    if content.len() as u64 > EDIT_LIMIT {
        return Err(ApiError(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Content exceeds editor limit".into(),
        ));
    }
    if let Some(name) = data["new_name"].as_str().filter(|s| !s.is_empty()) {
        let target = safe_child(path.parent().unwrap_or_else(|| Path::new(".")), name)?;
        if path != target {
            // Check the source link itself before renaming: a symlink or a special
            // file must not be moved just because the editor can save through it.
            let meta = tokio::fs::symlink_metadata(&path).await?;
            if !meta.is_file() {
                return Err(bad("Source must be a regular file"));
            }
            match tokio::fs::symlink_metadata(&target).await {
                Ok(_) if data["overwrite"].as_bool() != Some(true) => {
                    return Err(ApiError(
                        StatusCode::CONFLICT,
                        "A file with the new name already exists".into(),
                    ));
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            tokio::fs::rename(&path, &target).await?;
            path = target;
        }
    }
    // Editing a symlink keeps the link intact and saves its target, like a normal
    // file editor. Stage beside the destination to avoid partial writes.
    let destination = match tokio::fs::symlink_metadata(&path).await {
        Ok(meta) if meta.file_type().is_symlink() => tokio::fs::canonicalize(&path).await?,
        Ok(meta) if meta.is_file() => path.clone(),
        Ok(_) => return Err(bad("Destination must be a regular file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => path.clone(),
        Err(error) => return Err(error.into()),
    };
    let stage = TempUpload(
        destination
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(format!(".winmng-edit-{}", crate::random_id())),
    );
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&stage.0)
        .await?;
    file.write_all(content.as_bytes()).await?;
    file.flush().await?;
    drop(file);
    crate::common::fs::replace_file(&stage.0, &destination).await?;
    Ok(Json(json!({"status":"ok","path":client_path(&path)})))
}

async fn files_paste(Json(data): Json<Value>) -> Result<Json<Value>, ApiError> {
    let sources = paths_from(&data, "sources")?;
    let destination = json_path(&data, "dest")?;
    let cut = match data["action"].as_str().unwrap_or("copy") {
        "copy" => false,
        "cut" | "move" => true,
        _ => return Err(bad("Invalid paste action")),
    };
    blocking(move || {
        if !destination.is_dir() {
            return Err(bad("Destination is not a directory"));
        }
        let mut copied = Vec::new();
        let mut errors = Vec::new();
        for source in sources {
            let Some(filename) = source.file_name() else {
                errors.push("Cannot paste filesystem root".to_string());
                continue;
            };
            let target = destination.join(filename);
            // Refuse to overwrite in either direction: a successful cut rename
            // would otherwise silently replace an existing destination.
            if fs::symlink_metadata(&target).is_ok() {
                errors.push(format!(
                    "{}: destination already exists",
                    source.display()
                ));
                continue;
            }
            let result = if cut {
                match fs::rename(&source, &target) {
                    Ok(()) => Ok(()),
                    Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
                        copy_path(&source, &target).and_then(|()| remove_path(&source))
                    }
                    Err(e) => Err(e),
                }
            } else {
                copy_path(&source, &target)
            };
            match result {
                Ok(()) => copied.push(filename.to_string_lossy().into_owned()),
                // Keep going so one bad item does not abort the whole paste.
                Err(e) => errors.push(format!("{}: {e}", source.display())),
            }
        }
        if errors.is_empty() {
            Ok(Json(json!({"status":"ok","pasted":copied})))
        } else {
            Ok(Json(json!({"status":"partial","pasted":copied,"error":errors.join("; ")})))
        }
    })
    .await
}

fn executable(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        for extension in if cfg!(windows) {
            &[".exe", ""][..]
        } else {
            &[""][..]
        } {
            let path = dir.join(format!("{name}{extension}"));
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

fn archive_files(
    sources: &[PathBuf],
    output: &Path,
) -> Result<Vec<(PathBuf, String, bool)>, String> {
    let mut entries = Vec::new();
    let output_abs = if output.exists() {
        fs::canonicalize(output).map_err(|e| e.to_string())?
    } else {
        fs::canonicalize(output.parent().unwrap_or_else(|| Path::new(".")))
            .map_err(|e| e.to_string())?
            .join(output.file_name().ok_or("Invalid archive name")?)
    };
    for source in sources {
        let name = source
            .file_name()
            .ok_or("Cannot archive filesystem root")?
            .to_string_lossy()
            .to_string();
        let mut pending = vec![(source.clone(), name)];
        while let Some((path, name)) = pending.pop() {
            let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() {
                return Err(format!("Cannot archive symbolic link: {}", path.display()));
            }
            let path_abs = fs::canonicalize(&path).map_err(|e| e.to_string())?;
            if path_abs == output_abs {
                continue;
            }
            if meta.is_dir() {
                entries.push((path.clone(), format!("{name}/"), true));
                for entry in fs::read_dir(path).map_err(|e| e.to_string())? {
                    let entry = entry.map_err(|e| e.to_string())?;
                    pending.push((
                        entry.path(),
                        format!("{name}/{}", entry.file_name().to_string_lossy()),
                    ));
                }
            } else if meta.is_file() {
                entries.push((path, name, false));
            } else {
                return Err("Cannot archive a special file".into());
            }
        }
    }
    Ok(entries)
}

pub fn write_zip(sources: &[PathBuf], output: &Path, level: i64) -> Result<(), String> {
    write_zip_progress(sources, output, level, |_| {})
}

fn write_zip_progress(
    sources: &[PathBuf],
    output: &Path,
    level: i64,
    progress: impl Fn(i32),
) -> Result<(), String> {
    let entries = archive_files(sources, output)?;
    let stage =
        TempUpload(output.with_file_name(format!(".winmng-archive-{}", crate::random_id())));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&stage.0)
        .map_err(|e| e.to_string())?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(level.clamp(0, 9)));
    let total = entries
        .iter()
        .filter(|(_, _, dir)| !dir)
        .filter_map(|(path, _, _)| fs::metadata(path).ok())
        .map(|m| m.len())
        .sum::<u64>()
        .max(1);
    let mut copied = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    for (path, name, is_dir) in entries {
        if is_dir {
            zip.add_directory(name, options)
                .map_err(|e| e.to_string())?;
            continue;
        }
        zip.start_file(name, options).map_err(|e| e.to_string())?;
        let mut file = File::open(path).map_err(|e| e.to_string())?;
        loop {
            let count = file.read(&mut buffer).map_err(|e| e.to_string())?;
            if count == 0 {
                break;
            }
            zip.write_all(&buffer[..count]).map_err(|e| e.to_string())?;
            copied = copied.saturating_add(count as u64);
            progress((copied.saturating_mul(100) / total).min(99) as i32);
        }
    }
    zip.finish().map_err(|e| e.to_string())?;
    fs::rename(&stage.0, output).map_err(|e| e.to_string())?;
    Ok(())
}

/// Validate native archive paths before creating output; reject traversal and link parents.
fn archive_target(root: &Path, relative: &Path) -> Result<PathBuf, String> {
    if relative.as_os_str().is_empty() || relative.is_absolute() {
        return Err("Invalid archive path".into());
    }
    let mut target = root.to_path_buf();
    for component in relative.components() {
        match component {
            Component::Normal(name) => {
                #[cfg(windows)]
                {
                    let name_string = name.to_string_lossy();
                    if !valid_windows_component(&name_string) {
                        return Err("Invalid Windows archive filename".into());
                    }
                }
                target.push(name);
                if let Ok(meta) = fs::symlink_metadata(&target)
                    && meta.file_type().is_symlink()
                {
                    return Err("Archive destination contains a symbolic link".into());
                }
            }
            Component::CurDir => {}
            _ => return Err("Archive entry escapes destination".into()),
        }
    }
    if !target.starts_with(root) || target == root {
        return Err("Invalid archive entry".into());
    }
    Ok(target)
}

pub fn extract_zip(archive: &Path, destination: &Path, overwrite: bool) -> Result<(), String> {
    fs::create_dir_all(destination).map_err(|e| e.to_string())?;
    let root = fs::canonicalize(destination).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(File::open(archive).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    for index in 0..zip.len() {
        let entry = zip.by_index(index).map_err(|e| e.to_string())?;
        if entry
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 == 0o120000)
        {
            return Err("Archive symbolic links are not supported".into());
        }
        let path = entry
            .enclosed_name()
            .ok_or("Archive entry escapes destination")?;
        archive_target(&root, &path)?;
    }
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(|e| e.to_string())?;
        let path = entry.enclosed_name().ok_or("Invalid archive path")?;
        let target = archive_target(&root, &path)?;
        if entry.is_dir() {
            fs::create_dir_all(target).map_err(|e| e.to_string())?;
            continue;
        }
        if target.exists() && !overwrite {
            continue;
        }
        let parent = target.parent().ok_or("Invalid target")?;
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        // Recheck all parents after creation, then atomically install a regular file.
        archive_target(&root, &path)?;
        let stage = TempUpload(parent.join(format!(".winmng-extract-{}", crate::random_id())));
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&stage.0)
            .map_err(|e| e.to_string())?;
        io::copy(&mut entry, &mut output).map_err(|e| e.to_string())?;
        output.flush().map_err(|e| e.to_string())?;
        drop(output);
        fs::rename(&stage.0, &target).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn extract_tar_reader(
    reader: impl Read,
    destination: &Path,
    overwrite: bool,
) -> Result<(), String> {
    fs::create_dir_all(destination).map_err(|e| e.to_string())?;
    let root = fs::canonicalize(destination).map_err(|e| e.to_string())?;
    let mut archive = tar::Archive::new(reader);
    for entry in archive.entries().map_err(|e| e.to_string())? {
        let mut entry = entry.map_err(|e| e.to_string())?;
        let kind = entry.header().entry_type();
        if !kind.is_file() && !kind.is_dir() {
            return Err("Archive links and special files are not supported".into());
        }
        let relative = entry.path().map_err(|e| e.to_string())?.into_owned();
        // Root directory entries are common in tar files and do not create an output file.
        if relative == Path::new(".") {
            continue;
        }
        let target = archive_target(&root, &relative)?;
        if kind.is_dir() {
            fs::create_dir_all(target).map_err(|e| e.to_string())?;
            continue;
        }
        if target.exists() && !overwrite {
            continue;
        }
        let parent = target.parent().ok_or("Invalid archive path")?;
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        archive_target(&root, &relative)?;
        let stage = TempUpload(parent.join(format!(".winmng-extract-{}", crate::random_id())));
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&stage.0)
            .map_err(|e| e.to_string())?;
        io::copy(&mut entry, &mut output).map_err(|e| e.to_string())?;
        output.flush().map_err(|e| e.to_string())?;
        drop(output);
        fs::rename(&stage.0, &target).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Estimate the uncompressed payload from archive metadata (zip central directory
/// or tar headers) so the free-space check is not fooled by a small compressed file.
fn archive_uncompressed_size(archive: &Path) -> Result<u64, String> {
    let name = archive
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    if name.ends_with(".zip") {
        let mut zip = zip::ZipArchive::new(File::open(archive).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let mut total = 0u64;
        for index in 0..zip.len() {
            let entry = zip.by_index_raw(index).map_err(|e| e.to_string())?;
            total = total.saturating_add(entry.size());
        }
        return Ok(total);
    }
    if name.ends_with(".tar") {
        return tar_uncompressed_size(File::open(archive).map_err(|e| e.to_string())?);
    }
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        return tar_uncompressed_size(flate2::read::GzDecoder::new(
            File::open(archive).map_err(|e| e.to_string())?,
        ));
    }
    // Single-file gzip has no size field; its compressed size is a lower bound
    // while extraction is capped by the disk itself.
    Ok(fs::metadata(archive).map(|m| m.len()).unwrap_or(0))
}

fn tar_uncompressed_size(reader: impl Read) -> Result<u64, String> {
    let mut archive = tar::Archive::new(reader);
    let mut total = 0u64;
    for entry in archive.entries().map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let kind = entry.header().entry_type();
        if kind.is_file() {
            total = total.saturating_add(entry.header().size().map_err(|e| e.to_string())?);
        }
    }
    Ok(total)
}

fn extract_native(archive: &Path, destination: &Path, overwrite: bool) -> Result<(), String> {
    let name = archive
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    if name.ends_with(".zip") {
        return extract_zip(archive, destination, overwrite);
    }
    let file = File::open(archive).map_err(|e| e.to_string())?;
    if name.ends_with(".tar") {
        return extract_tar_reader(file, destination, overwrite);
    }
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        return extract_tar_reader(flate2::read::GzDecoder::new(file), destination, overwrite);
    }
    if name.ends_with(".gz") {
        fs::create_dir_all(destination).map_err(|e| e.to_string())?;
        let root = fs::canonicalize(destination).map_err(|e| e.to_string())?;
        let original_name = archive.file_stem().ok_or("Invalid gzip name")?;
        let target = archive_target(&root, Path::new(original_name))?;
        if target.exists() && !overwrite {
            return Ok(());
        }
        let stage = TempUpload(root.join(format!(".winmng-extract-{}", crate::random_id())));
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&stage.0)
            .map_err(|e| e.to_string())?;
        io::copy(&mut flate2::read::GzDecoder::new(file), &mut output)
            .map_err(|e| e.to_string())?;
        drop(output);
        return fs::rename(&stage.0, target).map_err(|e| e.to_string());
    }
    Err(format!("Unsupported archive format: {}", archive.display()))
}

fn write_tar(sources: &[PathBuf], output: &Path, gzip: bool, level: i64) -> Result<(), String> {
    let entries = archive_files(sources, output)?;
    let stage =
        TempUpload(output.with_file_name(format!(".winmng-archive-{}", crate::random_id())));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&stage.0)
        .map_err(|e| e.to_string())?;
    fn append<W: Write>(writer: W, entries: &[(PathBuf, String, bool)]) -> Result<W, String> {
        let mut writer = tar::Builder::new(writer);
        for (path, name, is_dir) in entries {
            if *is_dir {
                writer.append_dir(name, path).map_err(|e| e.to_string())?;
            } else {
                writer
                    .append_path_with_name(path, name)
                    .map_err(|e| e.to_string())?;
            }
        }
        writer.finish().map_err(|e| e.to_string())?;
        writer.into_inner().map_err(|e| e.to_string())
    }
    if gzip {
        let encoder =
            flate2::write::GzEncoder::new(file, flate2::Compression::new(level.clamp(0, 9) as u32));
        let encoder = append(encoder, &entries)?;
        encoder
            .finish()
            .map_err(|e| e.to_string())?
            .flush()
            .map_err(|e| e.to_string())?;
    } else {
        append(file, &entries)?.flush().map_err(|e| e.to_string())?;
    }
    fs::rename(&stage.0, output).map_err(|e| e.to_string())?;
    Ok(())
}

async fn files_compress(Json(mut data): Json<Value>) -> Result<Json<Value>, ApiError> {
    let sources = paths_from(&data, "sources")?;
    let destination = json_path(&data, "dest_dir")?;
    let mut name = data["archive_name"]
        .take()
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    if name.is_empty() {
        name = format!("archive_{}.zip", crate::now() as u64);
    }
    if !name.to_lowercase().ends_with(".zip") {
        name.push_str(".zip");
    }
    let output = safe_child(&destination, &name)?;
    blocking(move || {
        write_zip(&sources, &output, 6).map_err(err)?;
        Ok(Json(
            json!({"status":"ok","archive_path":client_path(&output)}),
        ))
    })
    .await
}

async fn files_extract(Json(data): Json<Value>) -> Result<Json<Value>, ApiError> {
    let source = json_path(&data, "zip_path")?;
    let destination = json_path(&data, "dest_dir")?;
    let overwrite = data["overwrite"].as_bool().unwrap_or(true);
    blocking(move || {
        extract_native(&source, &destination, overwrite).map_err(err)?;
        Ok(Json(json!({"status":"ok"})))
    })
    .await
}

async fn archive_capabilities(State(state): State<AppState>) -> Json<Value> {
    let seven = state.files.seven.is_some();
    let mut compress = vec!["zip", "tar", "gztar"];
    let mut extract = vec!["zip", "tar", "tar.gz", "tgz", "gz"];
    if seven {
        compress.extend(["7z", "gzip", "bz2", "xz"]);
        extract.extend(["7z", "rar", "iso", "cab", "xz", "bz2"]);
    }
    Json(
        json!({"has_7z":seven,"compress_formats":compress,"extract_formats":extract,"levels":["fast","normal","max"]}),
    )
}

fn archive_output(destination: &Path, data: &Value, format: &str) -> Result<PathBuf, ApiError> {
    let extension = match format {
        "gztar" => "tar.gz",
        "gzip" => "gz",
        other => other,
    };
    let mut name = data["archive_name"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    if name.is_empty() {
        name = format!("archive_{}.{}", crate::now() as u64, extension);
    } else if !name.to_lowercase().ends_with(&format!(".{extension}")) {
        name.push('.');
        name.push_str(extension);
    }
    safe_child(destination, &name)
}

fn seven_extract(
    executable: &Path,
    archive: &Path,
    destination: &Path,
    overwrite: bool,
) -> Result<(), String> {
    // Extract third-party formats to an isolated directory, inspect every resulting node,
    // then copy regular files into their validated destinations. Native zip/tar paths avoid this.
    let staging = destination.join(format!(".winmng-unpack-{}", crate::random_id()));
    fs::create_dir(&staging).map_err(|e| e.to_string())?;
    let result = (|| {
        // Reject link entries before an external extractor can follow one. `7z l -slt`
        // prints one record per entry; consume it incrementally to bound memory.
        let mut listing = std::process::Command::new(executable)
            .args(["l", "-slt", "-ba", "--"])
            .arg(archive)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let validation = (|| {
            use std::io::BufRead;
            let stdout = listing.stdout.take().ok_or("7z listing unavailable")?;
            let mut reader = io::BufReader::new(stdout);
            let mut line = Vec::new();
            loop {
                line.clear();
                let count = reader
                    .by_ref()
                    .take(128 * 1024)
                    .read_until(b'\n', &mut line)
                    .map_err(|e| e.to_string())?;
                if count == 0 {
                    break;
                }
                if count == 128 * 1024 && !line.ends_with(b"\n") {
                    return Err("Archive entry name is too long".into());
                }
                let line = String::from_utf8_lossy(&line);
                let line = line.trim_end();
                if let Some(path) = line.strip_prefix("Path = ") {
                    archive_target(&staging, Path::new(path))?;
                }
                if line.starts_with("Symbolic Link = ")
                    || line.starts_with("Hard Link = ")
                    || line
                        .strip_prefix("Attributes = ")
                        .is_some_and(|a| a.split_whitespace().any(|a| a.starts_with('l')))
                {
                    return Err("Archive links are not supported".into());
                }
            }
            Ok::<(), String>(())
        })();
        if validation.is_err() {
            let _ = listing.kill();
        }
        let status = listing.wait().map_err(|e| e.to_string())?;
        validation?;
        if !status.success() {
            return Err(format!("7z listing exited with {status}"));
        }
        let status = std::process::Command::new(executable)
            .args(["x", "-y", "-bd", "-bso0", "-bse0", "-mmt=1"])
            .arg(format!("-o{}", staging.display()))
            .arg("--")
            .arg(archive)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("7z exited with {status}"));
        }
        let root = fs::canonicalize(destination).map_err(|e| e.to_string())?;
        let mut dirs = vec![staging.clone()];
        let mut files = Vec::new();
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                let path = entry.path();
                let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
                if meta.file_type().is_symlink() || (!meta.is_dir() && !meta.is_file()) {
                    return Err("Archive contains a link or special file".into());
                }
                let target = archive_target(
                    &root,
                    path.strip_prefix(&staging).map_err(|e| e.to_string())?,
                )?;
                if meta.is_dir() {
                    dirs.push(path.clone());
                }
                files.push((path, target, meta.is_dir()));
            }
        }
        for (path, target, is_dir) in files {
            if is_dir {
                fs::create_dir_all(target).map_err(|e| e.to_string())?;
            } else if overwrite || !target.exists() {
                fs::create_dir_all(target.parent().ok_or("Invalid destination")?)
                    .map_err(|e| e.to_string())?;
                fs::copy(path, target).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(staging);
    result
}

async fn archive_start(
    State(state): State<AppState>,
    Json(data): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let mode = required(&data, "mode")?.to_string();
    if mode != "compress" && mode != "extract" {
        return Err(bad("mode must be compress or extract"));
    }
    let sources = paths_from(&data, "sources")?;
    let destination = json_path(&data, "dest_dir")?;
    let format = data["format"].as_str().unwrap_or("zip").to_lowercase();
    if !["zip", "tar", "gztar", "7z", "gzip", "bz2", "xz"].contains(&format.as_str()) {
        return Err(bad("Unsupported archive format"));
    }
    if mode == "compress"
        && !["zip", "tar", "gztar"].contains(&format.as_str())
        && state.files.seven.is_none()
    {
        return Err(bad("This archive format requires 7z"));
    }
    let output = if mode == "compress" {
        Some(archive_output(&destination, &data, &format)?)
    } else {
        None
    };
    let overwrite = data["overwrite"].as_str().unwrap_or("skip") == "all";
    let extract = mode == "extract";
    let level = match data["level"].as_str().unwrap_or("normal") {
        "fast" => 1,
        "max" => 9,
        _ => 6,
    };
    let force = data["force"].as_bool().unwrap_or(false);
    let sources_for_size = sources.clone();
    let destination_for_size = destination.clone();
    let (needed, free) = blocking(move || {
        if !destination_for_size.is_dir() {
            return Err(bad("dest_dir is not a folder"));
        }
        let mut needed = 0u64;
        for source in &sources_for_size {
            // Extraction writes uncompressed contents, so estimate from the
            // archive metadata instead of the (possibly tiny) archive size.
            let size = if extract {
                archive_uncompressed_size(source).unwrap_or_else(|_| folder_size(source).unwrap_or(0))
            } else {
                folder_size(source)?
            };
            needed = needed.saturating_add(size);
        }
        Ok((needed, disk_space(&destination_for_size).1))
    })
    .await?;
    if free > 0 && needed > free && !force {
        return Ok(Json(
            json!({"status":"need_confirm","needed_bytes":needed,"free_bytes":free,"message":"Not enough free space"}),
        ));
    }
    if let Some(output) = &output
        && output.exists()
        && !overwrite
    {
        return Err(bad(
            "Archive already exists; choose overwrite all or a new name",
        ));
    }
    let files = state.files.clone();
    let id = files.add_task(format!("{mode}:{format}"), &mode)?;
    let task_id = id.clone();
    tokio::task::spawn_blocking(move || {
        let result = (|| {
            if mode == "compress" {
                let output = output.ok_or("Archive output missing")?;
                match format.as_str() {
                    "zip" => write_zip_progress(&sources, &output, level, |pct| {
                        files.progress(&task_id, pct)
                    }),
                    "tar" => write_tar(&sources, &output, false, level),
                    "gztar" => write_tar(&sources, &output, true, level),
                    _ => {
                        let seven = files.seven.as_ref().ok_or("7z is not installed")?;
                        let kind = if format == "bz2" {
                            "bzip2"
                        } else {
                            format.as_str()
                        };
                        if ["gzip", "bzip2", "xz"].contains(&kind)
                            && (sources.len() != 1 || !sources[0].is_file())
                        {
                            return Err("This format compresses one regular file; use tar.gz or zip for folders and multiple files".into());
                        }
                        // 7z appends to an existing archive, so write to a staged
                        // name and rename only on success: a failed run must not
                        // leave a half-written archive under the requested name.
                        let stage = TempUpload(output.with_file_name(format!(
                            ".winmng-archive-{}",
                            crate::random_id()
                        )));
                        let mut command = std::process::Command::new(seven);
                        command.args(["a", "-y", "-bd", "-bso0", "-bse0", "-mmt=1"]);
                        // LZMA's level-9 default dictionary can consume hundreds of MiB.
                        if ["7z", "xz"].contains(&kind) {
                            command.arg("-md=16m");
                        }
                        let status = command
                            .arg(format!("-t{kind}"))
                            .arg(format!("-mx={level}"))
                            .arg(&stage.0)
                            .arg("--")
                            .args(&sources)
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null())
                            .status()
                            .map_err(|e| e.to_string())?;
                        if status.success() {
                            fs::rename(&stage.0, &output).map_err(|e| e.to_string())
                        } else {
                            Err(format!("7z exited with {status}"))
                        }
                    }
                }
            } else {
                let total = sources.len().max(1);
                for (index, source) in sources.iter().enumerate() {
                    let name = source.to_string_lossy().to_lowercase();
                    if [".zip", ".tar", ".tar.gz", ".tgz", ".gz"]
                        .iter()
                        .any(|ext| name.ends_with(ext))
                    {
                        extract_native(source, &destination, overwrite)?;
                    } else if let Some(seven) = &files.seven {
                        seven_extract(seven, source, &destination, overwrite)?;
                    } else {
                        return Err(format!("Unsupported archive format: {}", source.display()));
                    }
                    files.progress(&task_id, ((index + 1) * 100 / total).min(99) as i32);
                }
                Ok(())
            }
        })();
        files.finish(&task_id, result);
    });
    Ok(Json(
        json!({"status":"started","task_id":id,"needed_bytes":needed,"free_bytes":free}),
    ))
}

/// True when `ip` is not a publicly routable unicast address. Loopback,
/// private, link-local, unspecified, shared, benchmark and documentation
/// ranges are all refused, as are IPv6 unique-local and multicast addresses.
/// IPv4-mapped IPv6 addresses are classified by their embedded IPv4 address.
fn restricted_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            v4.is_unspecified()
                || v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                // 100.64.0.0/10 carrier-grade NAT, 192.0.0.0/24 IETF,
                // 198.18.0.0/15 benchmark, 240.0.0.0/4 reserved.
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && (18..20).contains(&b))
                || a >= 240
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return restricted_ip(IpAddr::V4(v4));
            }
            v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_multicast()
                // fc00::/7 unique-local, including fd00:ec2::254 (cloud metadata).
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                // fe80::/10 link-local.
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                // 64:ff9b::/96 NAT64 maps arbitrary IPv4 targets.
                || v6.segments()[..6] == [0x64, 0xff9b, 0, 0, 0, 0]
        }
    }
}

/// A URL may only use http/https and its host must not be a restricted literal.
fn check_url_literal(url: &reqwest::Url) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Only HTTP and HTTPS URLs are supported".into());
    }
    let Some(host) = url.host_str() else {
        return Err("URL has no host".into());
    };
    // `host_str` keeps the brackets around IPv6 addresses.
    let literal = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = literal.parse::<IpAddr>()
        && restricted_ip(ip)
    {
        return Err(format!("Download address is not allowed: {ip}"));
    }
    Ok(())
}

/// Resolve `host` (if it is a name) and refuse the URL when any address is restricted.
/// Resolution in the validator and in the HTTP client share the platform resolver,
/// so a name cannot pass here and connect somewhere else.
async fn check_url_hosts(url: &reqwest::Url) -> Result<(), String> {
    check_url_literal(url)?;
    let host = url.host_str().ok_or("URL has no host")?;
    let literal = host.trim_start_matches('[').trim_end_matches(']');
    if literal.parse::<IpAddr>().is_err() {
        let port = url.port_or_known_default().unwrap_or(80);
        let addresses: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| format!("Cannot resolve {host}: {e}"))?
            .collect();
        if addresses.is_empty() {
            return Err(format!("Cannot resolve {host}"));
        }
        if let Some(bad) = addresses.iter().find(|a| restricted_ip(a.ip())) {
            return Err(format!("Download address is not allowed: {}", bad.ip()));
        }
    }
    Ok(())
}

/// Request `url` and follow redirects one hop at a time, validating each target
/// before it is fetched. The final response is returned.
async fn send_checked(
    client: &reqwest::Client,
    mut url: reqwest::Url,
) -> Result<reqwest::Response, String> {
    for _ in 0..=MAX_REDIRECTS {
        check_url_hosts(&url).await?;
        let response = client
            .get(url.clone())
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !response.status().is_redirection() {
            return Ok(response);
        }
        let location = response
            .headers()
            .get(header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .ok_or("Redirect without a location")?;
        url = url.join(location).map_err(|e| e.to_string())?;
    }
    Err("Too many redirects".into())
}

async fn files_wget(
    State(state): State<AppState>,
    Json(data): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let url = reqwest::Url::parse(required(&data, "url")?).map_err(|e| bad(e.to_string()))?;
    check_url_hosts(&url).await.map_err(bad)?;
    let destination = native_path(data["path"].as_str().unwrap_or(DEFAULT_PATH));
    if !tokio::fs::metadata(&destination).await?.is_dir() {
        return Err(bad("Destination is not a folder"));
    }
    let name = url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .filter(|n| !n.is_empty())
        .unwrap_or("download")
        .to_string();
    let output = safe_child(&destination, &name)?;
    let files = state.files.clone();
    let id = files.add_task(name.clone(), "download")?;
    let task_id = id.clone();
    tokio::spawn(async move {
        let result = async {
            let response = send_checked(&files.client, url)
                .await?
                .error_for_status()
                .map_err(|e| e.to_string())?;
            let total = response.content_length().unwrap_or(0);
            if total > MAX_DOWNLOAD {
                return Err(format!(
                    "Download exceeds the {} MiB limit",
                    MAX_DOWNLOAD / (1024 * 1024)
                ));
            }
            let stage =
                TempUpload(destination.join(format!(".winmng-download-{}", crate::random_id())));
            let mut output_file = tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&stage.0)
                .await
                .map_err(|e| e.to_string())?;
            let mut stream = response.bytes_stream();
            let mut downloaded = 0u64;
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|e| e.to_string())?;
                downloaded = downloaded.saturating_add(chunk.len() as u64);
                if downloaded > MAX_DOWNLOAD {
                    // The partial file is removed when the staging guard drops.
                    return Err(format!(
                        "Download exceeds the {} MiB limit",
                        MAX_DOWNLOAD / (1024 * 1024)
                    ));
                }
                output_file
                    .write_all(&chunk)
                    .await
                    .map_err(|e| e.to_string())?;
                files.progress(
                    &task_id,
                    downloaded
                        .saturating_mul(100)
                        .checked_div(total)
                        .map_or(-1, |pct| pct.min(99) as i32),
                );
            }
            output_file.flush().await.map_err(|e| e.to_string())?;
            drop(output_file);
            tokio::fs::rename(&stage.0, &output)
                .await
                .map_err(|e| e.to_string())?;
            Ok(())
        }
        .await;
        files.finish(&task_id, result);
    });
    Ok(Json(
        json!({"status":"downloading","task_id":id,"filename":name}),
    ))
}

async fn files_transfers(State(state): State<AppState>) -> Json<Value> {
    Json(json!(
        *state
            .files
            .transfers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    ))
}

async fn files_transfers_clear(
    State(state): State<AppState>,
    Json(data): Json<Value>,
) -> Json<Value> {
    let mut tasks = state
        .files
        .transfers
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(ids) = data["task_ids"].as_array().filter(|a| !a.is_empty()) {
        for id in ids.iter().filter_map(Value::as_str) {
            if tasks.get(id).is_some_and(|t| t.done) {
                tasks.remove(id);
            }
        }
    } else {
        tasks.retain(|_, task| !task.done);
    }
    Json(json!({"status":"ok"}))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Self {
            let dir =
                std::env::temp_dir().join(format!("winmng-files-test-{}", crate::random_id()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    /// Removes a directory tree on drop, for tests that need a short base path.
    struct DirGuard(PathBuf);
    impl Drop for DirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn picker_creates_native_unicode_children_without_overwriting() {
        let dir = TestDir::new();
        let root = fs::canonicalize(&dir.0).unwrap();
        let file_name = "tiếng Việt 'quoted' file.txt";
        let folder_name = "thư mục 🗂";
        for (name, kind) in [(file_name, "file"), (folder_name, "directory")] {
            let Json(created) = files_create(Json(json!({"path":root,"name":name,"kind":kind})))
                .await
                .unwrap();
            let child = root.join(name);
            assert_eq!(created["path"], client_path(&child));
            assert_eq!(child.is_dir(), kind == "directory");
            assert_eq!(child.is_file(), kind == "file");
            let Json(picked) = files_pick(Json(json!({"path":child,"mode":kind})))
                .await
                .unwrap();
            assert_eq!(picked["path"], created["path"]);
            assert_eq!(picked["name"], name);
            assert_eq!(picked["isDirectory"], kind == "directory");
        }
        let original = root.join(file_name);
        fs::write(&original, "keep existing content").unwrap();
        for kind in ["file", "directory"] {
            let error = files_create(Json(json!({"path":root,"name":file_name,"kind":kind})))
                .await
                .unwrap_err();
            assert_eq!(error.0, StatusCode::CONFLICT);
            assert_eq!(
                fs::read_to_string(&original).unwrap(),
                "keep existing content"
            );
            let error = files_create(Json(json!({"path":root,"name":folder_name,"kind":kind})))
                .await
                .unwrap_err();
            assert_eq!(error.0, StatusCode::CONFLICT);
        }
    }

    #[tokio::test]
    async fn picker_rejects_invalid_names_paths_modes_and_mismatched_types() {
        let dir = TestDir::new();
        let file = dir.0.join("file.txt");
        fs::write(&file, "original").unwrap();
        for name in ["", ".", "..", "../outside", "nested/file", "null\0name"] {
            let error = files_create(Json(json!({"path":dir.0,"name":name,"kind":"file"})))
                .await
                .unwrap_err();
            assert_eq!(error.0, StatusCode::BAD_REQUEST, "{name:?}");
        }
        for data in [
            json!({"path":dir.0,"name":"new","kind":"unsupported"}),
            json!({"path":"x".repeat(32 * 1024 + 1),"name":"new","kind":"file"}),
            json!({"path":"null\0path","name":"new","kind":"file"}),
            json!({"name":"new","kind":"file"}),
            json!({"path":file,"name":"new","kind":"file"}),
        ] {
            assert_eq!(
                files_create(Json(data)).await.unwrap_err().0,
                StatusCode::BAD_REQUEST
            );
        }
        for data in [
            json!({"path":dir.0,"mode":"file"}),
            json!({"path":file,"mode":"directory"}),
            json!({"path":file,"mode":"unsupported"}),
            json!({"path":file,"mode":false}),
            json!({"path":"x".repeat(32 * 1024 + 1)}),
            json!({"path":"null\0path"}),
            json!({}),
        ] {
            assert_eq!(
                files_pick(Json(data)).await.unwrap_err().0,
                StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(
            files_pick(Json(json!({"path":dir.0.join("missing")})))
                .await
                .unwrap_err()
                .0,
            StatusCode::NOT_FOUND
        );
        let Json(picked) = files_pick(Json(json!({"path":file}))).await.unwrap();
        assert_eq!(picked["isDirectory"], false);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn picker_follows_links_and_rejects_special_files_without_opening_them() {
        use std::os::unix::{ffi::OsStrExt, fs::symlink, net::UnixListener};
        let dir = TestDir::new();
        let root = fs::canonicalize(&dir.0).unwrap();
        let name = "C:\\tiếng Việt ' \\";
        let target = root.join(name);
        let Json(created) = files_create(Json(json!({"path":root,"name":name,"kind":"file"})))
            .await
            .unwrap();
        assert_eq!(created["path"], target.to_string_lossy().as_ref());
        let link = root.join("link");
        symlink(&target, &link).unwrap();
        let Json(picked) = files_pick(Json(json!({"path":link,"mode":"file"})))
            .await
            .unwrap();
        assert_eq!(picked["path"], target.to_string_lossy().as_ref());
        let error = files_create(Json(json!({"path":root,"name":"link","kind":"file"})))
            .await
            .unwrap_err();
        assert_eq!(error.0, StatusCode::CONFLICT);
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        symlink("missing", root.join("broken")).unwrap();
        assert_eq!(
            files_create(Json(json!({"path":root,"name":"broken","kind":"file"})))
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            files_pick(Json(json!({"path":root.join("broken")})))
                .await
                .unwrap_err()
                .0,
            StatusCode::NOT_FOUND
        );
        let fifo = root.join("fifo");
        let fifo_name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_name.as_ptr(), 0o600) }, 0);
        let socket = root.join("socket");
        let _listener = UnixListener::bind(&socket).unwrap();
        for path in [fifo, socket] {
            assert_eq!(
                files_pick(Json(json!({"path":path}))).await.unwrap_err().0,
                StatusCode::BAD_REQUEST
            );
        }
    }

    #[test]
    fn drives_require_browsable_directories_instead_of_file_mounts() {
        let dir = TestDir::new();
        let file = dir.0.join("Docker hostname mount");
        fs::write(&file, "container-hostname").unwrap();
        assert!(browsable_drive(&dir.0));
        assert!(!browsable_drive(&file));
        assert!(!browsable_drive(&file.join("not-a-directory")));
        assert!(!browsable_drive(&dir.0.join("missing")));

        #[cfg(unix)]
        {
            use std::os::unix::{ffi::OsStrExt, fs::symlink, net::UnixListener};
            let directory_link = dir.0.join("directory link");
            let file_link = dir.0.join("file link");
            symlink(&dir.0, &directory_link).unwrap();
            symlink(&file, &file_link).unwrap();
            assert!(browsable_drive(&directory_link));
            assert!(!browsable_drive(&file_link));
            let fifo = dir.0.join("named pipe");
            let fifo_name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(fifo_name.as_ptr(), 0o600) }, 0);
            assert!(!browsable_drive(&fifo));
            let socket = dir.0.join("socket");
            let _listener = UnixListener::bind(&socket).unwrap();
            assert!(!browsable_drive(&socket));
        }
    }

    #[cfg(unix)]
    #[test]
    fn listings_distinguish_special_entries_and_follow_symlink_target_kinds() {
        use std::os::unix::{ffi::OsStrExt, fs::symlink, net::UnixListener};
        let dir = TestDir::new();
        fs::write(dir.0.join("regular"), "text").unwrap();
        fs::create_dir(dir.0.join("folder")).unwrap();
        symlink("regular", dir.0.join("file-link")).unwrap();
        symlink("folder", dir.0.join("directory-link")).unwrap();
        symlink("missing", dir.0.join("broken-link")).unwrap();
        let fifo = dir.0.join("named-pipe");
        let fifo_name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_name.as_ptr(), 0o600) }, 0);
        let _listener = UnixListener::bind(dir.0.join("socket")).unwrap();

        let listed = list_directory(&dir.0).unwrap();
        let items = listed["items"].as_array().unwrap();
        let item = |name: &str| items.iter().find(|item| item["name"] == name).unwrap();
        for name in ["regular", "file-link"] {
            assert_eq!(item(name)["is_file"], true, "{name}");
            assert_eq!(item(name)["is_dir"], false, "{name}");
            assert_eq!(item(name)["size"], 4, "{name}");
        }
        assert_eq!(item("file-link")["mtime"], item("regular")["mtime"]);
        for name in ["folder", "directory-link"] {
            assert_eq!(item(name)["is_dir"], true, "{name}");
            assert_eq!(item(name)["is_file"], false, "{name}");
        }
        for name in ["named-pipe", "socket", "broken-link"] {
            assert_eq!(item(name)["is_file"], false, "{name}");
            assert_eq!(item(name)["is_dir"], false, "{name}");
        }
    }

    #[tokio::test]
    async fn editor_rejects_nonregular_paths_with_an_api_error() {
        let dir = TestDir::new();
        let result = files_read(Json(json!({"path":dir.0}))).await;
        let error = result.unwrap_err();
        assert_eq!(error.0, StatusCode::BAD_REQUEST);
        assert_eq!(error.1, "Not a regular file");
        #[cfg(unix)]
        {
            use std::os::unix::net::UnixListener;
            let socket = dir.0.join("socket");
            let _listener = UnixListener::bind(&socket).unwrap();
            let error = files_read(Json(json!({"path":socket}))).await.unwrap_err();
            assert_eq!(error.0, StatusCode::BAD_REQUEST);
            assert_eq!(error.1, "Not a regular file");
        }
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn unix_file_endpoints_accept_and_return_native_paths() {
        let dir = TestDir::new();
        let native = fs::canonicalize(&dir.0)
            .unwrap()
            .join("C:\\folder\\quoted ' name");
        fs::create_dir(&native).unwrap();
        fs::write(native.join("file.txt"), "native path").unwrap();

        assert_eq!(native_path(native.to_str().unwrap()), native);
        assert_eq!(native_path("C:\\folder"), PathBuf::from("C:\\folder"));
        assert_eq!(
            client_path(&native),
            fs::canonicalize(&native).unwrap().to_string_lossy()
        );

        let Json(listed) = files_list(Json(json!({"path":native.to_string_lossy()})))
            .await
            .unwrap();
        assert_eq!(
            listed["path"],
            fs::canonicalize(&native)
                .unwrap()
                .to_string_lossy()
                .as_ref()
        );
        assert_eq!(listed["items"][0]["name"], "file.txt");

        let Json(searched) = files_search(Json(
            json!({"path":native.to_string_lossy(),"keyword":"file"}),
        ))
        .await
        .unwrap();
        assert_eq!(
            searched["path"],
            fs::canonicalize(&native)
                .unwrap()
                .to_string_lossy()
                .as_ref()
        );
        assert_eq!(searched["items"].as_array().unwrap().len(), 1);

        let Json(drives) = files_drives().await.unwrap();
        assert_eq!(drives["default_path"], "/");
        assert_eq!(drives["path_separator"], "/");
        assert!(
            drives["drives"]
                .as_array()
                .unwrap()
                .iter()
                .any(|drive| drive["path"] == "/")
        );
        for drive in drives["drives"].as_array().unwrap() {
            let path = Path::new(drive["path"].as_str().unwrap());
            assert!(path.is_dir(), "file mount leaked into drive list: {path:?}");
            assert!(
                fs::read_dir(path).is_ok(),
                "drive is not browsable: {path:?}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn editor_round_trip_keeps_native_paths_executable_mode_and_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = TestDir::new();
        let root = fs::canonicalize(&dir.0).unwrap();
        let original = root.join("tiếng Việt 'quoted' \\\"file.sh");
        fs::write(&original, b"#!/bin/sh\necho before\n").unwrap();
        fs::set_permissions(&original, fs::Permissions::from_mode(0o751)).unwrap();

        let Json(written) = files_write(Json(
            json!({"path":original,"content":"#!/bin/sh\necho after\n"}),
        ))
        .await
        .unwrap();
        assert_eq!(written["path"], original.to_string_lossy().as_ref());
        assert_eq!(
            fs::metadata(&original).unwrap().permissions().mode() & 0o777,
            0o751
        );

        let link = root.join("link.sh");
        symlink(&original, &link).unwrap();
        let _ = files_write(Json(
            json!({"path":link,"content":"echo through symlink\n"}),
        ))
        .await
        .unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(&original).unwrap(),
            "echo through symlink\n"
        );

        let Json(renamed) = files_rename(Json(
            json!({"old_path":original,"new_name":"renamed\\literal:script.sh"}),
        ))
        .await
        .unwrap();
        let native = root.join("renamed\\literal:script.sh");
        assert_eq!(renamed["new_path"], native.to_string_lossy().as_ref());
        let Json(read) = files_read(Json(json!({"path":native}))).await.unwrap();
        assert_eq!(read["content"], "echo through symlink\n");
        let Json(properties) = files_properties(Json(json!({"path":native})))
            .await
            .unwrap();
        assert_eq!(
            properties["properties"]["path"],
            native.to_string_lossy().as_ref()
        );
        assert_eq!(
            fs::metadata(&native).unwrap().permissions().mode() & 0o777,
            0o751
        );
        let response = stream_download(native).await.unwrap();
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap()
                .as_ref(),
            b"echo through symlink\n"
        );
    }

    #[tokio::test]
    async fn upload_reads_time_out_when_the_client_stalls() {
        // A multipart body that never terminates: next_chunk must give up at
        // the idle deadline instead of waiting forever for more bytes.
        let stream = futures_util::stream::once(async {
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(
                b"--b\r\nContent-Disposition: form-data; name=\"path\"\r\n\r\n",
            ))
        })
        .chain(futures_util::stream::pending());
        let request = axum::http::Request::builder()
            .header("content-type", "multipart/form-data; boundary=b")
            .body(axum::body::Body::from_stream(stream))
            .unwrap();
        let mut multipart = <Multipart as axum::extract::FromRequest<()>>::from_request(request, &())
            .await
            .unwrap();
        let mut field = multipart.next_field().await.unwrap().unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        // The field body never arrives, so the read hits the deadline (the
        // shorter of the 60 s idle limit and the 1 s test deadline).
        let error = next_chunk(deadline, &mut field).await.unwrap_err();
        assert_eq!(error.0, StatusCode::REQUEST_TIMEOUT);
    }

    #[test]
    fn upload_limits_reject_oversized_files_and_totals() {
        assert!(upload_limit(0, 0).is_ok());
        assert!(upload_limit(MAX_UPLOAD_FILE, MAX_UPLOAD_TOTAL).is_ok());
        let file = upload_limit(MAX_UPLOAD_FILE + 1, MAX_UPLOAD_FILE + 1).unwrap_err();
        assert_eq!(file.0, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(file.1.contains("each file"), "{}", file.1);
        let total = upload_limit(1, MAX_UPLOAD_TOTAL + 1).unwrap_err();
        assert_eq!(total.0, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(total.1.contains("whole request"), "{}", total.1);
    }

    #[test]
    fn filenames_and_archive_paths_cannot_escape() {
        let dir = TestDir::new();
        for name in ["", ".", "..", "../escape", "a/b"] {
            assert!(safe_child(&dir.0, name).is_err(), "{name}");
        }
        #[cfg(windows)]
        for name in ["a\\b", "C:escape", "bad\nname"] {
            assert!(safe_child(&dir.0, name).is_err(), "{name}");
        }
        assert!(safe_child(&dir.0, "bài tập.txt").is_ok());
        #[cfg(not(windows))]
        {
            // Both are valid Unix filenames and must not be rewritten as path separators.
            assert_eq!(
                safe_child(&dir.0, "C:literal").unwrap(),
                dir.0.join("C:literal")
            );
            assert_eq!(
                safe_child(&dir.0, "back\\slash").unwrap(),
                dir.0.join("back\\slash")
            );
        }
        for name in ["../escape", "/absolute", "a/../../escape"] {
            assert!(archive_target(&dir.0, Path::new(name)).is_err(), "{name}");
        }
        #[cfg(windows)]
        for name in ["a\\..\\escape", "C:escape"] {
            assert!(archive_target(&dir.0, Path::new(name)).is_err(), "{name}");
        }
        #[cfg(not(windows))]
        {
            assert_eq!(
                archive_target(&dir.0, Path::new("C:literal")).unwrap(),
                dir.0.join("C:literal")
            );
            assert_eq!(
                archive_target(&dir.0, Path::new("back\\slash")).unwrap(),
                dir.0.join("back\\slash")
            );
        }
    }

    #[test]
    fn windows_filenames_reject_devices_and_path_aliases() {
        for name in [
            "CON",
            "con.txt",
            "AUX .txt",
            "nul",
            "COM1.log",
            "lpt9",
            "COM¹",
            "LPT².txt",
            "CONIN$",
            "CONOUT$",
            "trailing.",
            "trailing ",
            "a:b",
            "a\\b",
            "a/b",
        ] {
            assert!(!valid_windows_component(name), "{name:?}");
            #[cfg(windows)]
            {
                assert!(safe_child(Path::new("C:\\"), name).is_err(), "{name:?}");
                if !name.contains(['/', '\\']) {
                    assert!(
                        archive_target(Path::new("C:\\"), Path::new(name)).is_err(),
                        "{name:?}"
                    );
                }
            }
        }
        for name in [
            "Tiếng Việt 😀.txt",
            "LPT10.txt",
            "COM0",
            "con-file.txt",
            "a ' & b.txt",
        ] {
            assert!(valid_windows_component(name), "{name:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn listings_flag_non_utf8_names_and_paths_reject_lossy_text() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let dir = TestDir::new();
        fs::write(dir.0.join("plain.txt"), b"text").unwrap();
        let raw = dir.0.join(OsStr::from_bytes(b"bad-\xff-name"));
        fs::write(&raw, b"raw").unwrap();

        let listed = list_directory(&dir.0).unwrap();
        let items = listed["items"].as_array().unwrap();
        let item = |name: &str| items.iter().find(|item| item["name"] == name).unwrap();
        assert_eq!(item("plain.txt")["raw_supported"], true);
        let lossy = raw.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(item(&lossy)["raw_supported"], false);

        // The displayed lossy path names a sibling with different bytes, so it
        // is refused instead of silently addressing a different file.
        let error = json_path(&json!({"path":raw.to_string_lossy()}), "path").unwrap_err();
        assert_eq!(error.0, StatusCode::BAD_REQUEST);
        assert_eq!(error.1, "Unsupported file name encoding");
        // Ordinary Unicode names with real replacement characters still work.
        let unicode = dir.0.join("real-\u{FFFD}-name");
        fs::write(&unicode, b"ok").unwrap();
        assert_eq!(
            json_path(&json!({"path":unicode.to_string_lossy()}), "path").unwrap(),
            unicode
        );
        // A lossy name with no matching sibling is just a missing path, not an
        // encoding error, so the caller gets the usual not-found handling.
        let absent = dir.0.join("absent-\u{FFFD}-name");
        assert_eq!(
            json_path(&json!({"path":absent.to_string_lossy()}), "path").unwrap(),
            absent
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn editor_rejects_non_utf8_content_without_rewriting_it() {
        use std::os::unix::ffi::OsStrExt;
        let dir = TestDir::new();
        let binary = dir.0.join("binary.bin");
        let original = b"header\xff\xfe\x00tail";
        fs::write(&binary, original).unwrap();
        let error = files_read(Json(json!({"path":binary})))
            .await
            .unwrap_err();
        assert_eq!(error.0, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        let _ = binary.as_os_str().as_bytes();
        assert_eq!(fs::read(&binary).unwrap(), original);
        let text = dir.0.join("text.txt");
        fs::write(&text, "xin chào").unwrap();
        let Json(read) = files_read(Json(json!({"path":text}))).await.unwrap();
        assert_eq!(read["content"], "xin chào");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn properties_omit_created_when_birth_time_is_unavailable() {
        let dir = TestDir::new();
        let path = dir.0.join("file.txt");
        fs::write(&path, "text").unwrap();
        let Json(properties) = files_properties(Json(json!({"path":path})))
            .await
            .unwrap();
        let properties = &properties["properties"];
        if fs::metadata(dir.0.join("file.txt"))
            .unwrap()
            .created()
            .is_ok()
        {
            assert!(properties["created"].as_f64().is_some());
        } else {
            assert!(properties.get("created").is_none());
        }
        assert!(properties["modified"].as_f64().unwrap() > 0.0);
    }

    #[test]
    fn zip_round_trip_preserves_unicode_empty_directories_and_skip() {
        let dir = TestDir::new();
        let source = dir.0.join("tệp");
        fs::create_dir_all(source.join("empty")).unwrap();
        fs::write(source.join("hello.txt"), "xin chào").unwrap();
        let zip = dir.0.join("archive.zip");
        write_zip(&[source], &zip, 1).unwrap();
        let dest = dir.0.join("out");
        extract_zip(&zip, &dest, false).unwrap();
        assert_eq!(
            fs::read_to_string(dest.join("tệp/hello.txt")).unwrap(),
            "xin chào"
        );
        assert!(dest.join("tệp/empty").is_dir());
        fs::write(dest.join("tệp/hello.txt"), "changed").unwrap();
        extract_zip(&zip, &dest, false).unwrap();
        assert_eq!(
            fs::read_to_string(dest.join("tệp/hello.txt")).unwrap(),
            "changed"
        );
        extract_zip(&zip, &dest, true).unwrap();
        assert_eq!(
            fs::read_to_string(dest.join("tệp/hello.txt")).unwrap(),
            "xin chào"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn zip_preserves_unix_colons_and_backslashes_in_filenames() {
        let dir = TestDir::new();
        let source = dir.0.join("source");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("C:literal"), b"colon").unwrap();
        fs::write(source.join("back\\slash"), b"backslash").unwrap();
        let archive = dir.0.join("native-names.zip");
        write_zip(&[source], &archive, 1).unwrap();
        let destination = dir.0.join("out");
        extract_zip(&archive, &destination, true).unwrap();
        assert_eq!(
            fs::read(destination.join("source/C:literal")).unwrap(),
            b"colon"
        );
        assert_eq!(
            fs::read(destination.join("source/back\\slash")).unwrap(),
            b"backslash"
        );
    }

    #[test]
    fn malicious_zip_does_not_write_outside_destination() {
        let dir = TestDir::new();
        let path = dir.0.join("bad.zip");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        zip.start_file("../escaped.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"bad").unwrap();
        zip.finish().unwrap();
        assert!(extract_zip(&path, &dir.0.join("out"), true).is_err());
        assert!(!dir.0.join("escaped.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn archive_cannot_write_through_existing_symlink() {
        use std::os::unix::fs::symlink;
        let dir = TestDir::new();
        let source = dir.0.join("source");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("file"), "safe").unwrap();
        let path = dir.0.join("test.zip");
        write_zip(&[source], &path, 1).unwrap();
        let output = dir.0.join("out");
        let outside = dir.0.join("outside");
        fs::create_dir(&output).unwrap();
        fs::create_dir(&outside).unwrap();
        symlink(&outside, output.join("source")).unwrap();
        assert!(extract_zip(&path, &output, true).is_err());
        assert!(!outside.join("file").exists());
    }

    #[test]
    fn recursive_copy_rejects_self_and_keeps_empty_folders() {
        let dir = TestDir::new();
        let source = dir.0.join("a");
        fs::create_dir_all(source.join("empty")).unwrap();
        fs::write(source.join("file"), b"copy me").unwrap();
        assert!(copy_path(&source, &source.join("child")).is_err());
        let dest = dir.0.join("b");
        copy_path(&source, &dest).unwrap();
        assert_eq!(fs::read(dest.join("file")).unwrap(), b"copy me");
        assert!(dest.join("empty").is_dir());
    }

    fn staged_leftovers(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".winmng-copy-"))
            .collect()
    }

    #[cfg(unix)]
    #[test]
    fn failed_copy_removes_stage_and_leaves_source_and_destination_untouched() {
        use std::os::unix::net::UnixListener;
        // Unix socket paths are limited to ~108 bytes, and TestDir names are long.
        let scratch = TestDir::new();
        let base = PathBuf::from("/tmp").join(format!("wfs-{}", crate::random_id()));
        fs::create_dir(&base).unwrap();
        let _ = scratch;
        let _cleanup = DirGuard(base.clone());
        let source = base.join("source");
        fs::create_dir_all(source.join("nested")).unwrap();
        fs::write(source.join("first.txt"), b"first").unwrap();
        let _listener = UnixListener::bind(source.join("nested/socket")).unwrap();
        let destination = base.join("destination");
        assert!(copy_path(&source, &destination).is_err());
        assert!(
            !destination.exists(),
            "a failed copy must not leave a partial destination"
        );
        assert!(staged_leftovers(&base).is_empty());
        assert_eq!(fs::read(source.join("first.txt")).unwrap(), b"first");
        assert!(fs::symlink_metadata(source.join("nested/socket")).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn failed_file_copy_keeps_existing_destination() {
        let dir = TestDir::new();
        let source = dir.0.join("source");
        fs::write(&source, b"new").unwrap();
        let destination = dir.0.join("destination");
        fs::write(&destination, b"keep").unwrap();
        // A directory in place of the file makes the final install rename fail.
        fs::remove_file(&destination).unwrap();
        fs::create_dir(&destination).unwrap();
        assert!(copy_path(&source, &destination).is_err());
        assert!(staged_leftovers(&dir.0).is_empty());
        assert_eq!(fs::read(&source).unwrap(), b"new");
    }

    #[tokio::test]
    async fn paste_reports_per_item_errors_without_aborting_the_batch() {
        let dir = TestDir::new();
        let destination = dir.0.join("dest");
        fs::create_dir(&destination).unwrap();
        let good = dir.0.join("good.txt");
        fs::write(&good, b"good").unwrap();
        let missing = dir.0.join("missing.txt");
        let Json(result) = files_paste(Json(json!({
            "sources":[missing, good],"dest":destination,"action":"copy"
        })))
        .await
        .unwrap();
        assert_eq!(result["status"], "partial");
        assert_eq!(result["pasted"], json!(["good.txt"]));
        assert!(result["error"].as_str().unwrap().contains("missing.txt"));
        assert_eq!(fs::read(destination.join("good.txt")).unwrap(), b"good");
    }

    #[tokio::test]
    async fn paste_never_overwrites_and_keeps_cut_source_on_failure() {
        let dir = TestDir::new();
        let destination = dir.0.join("dest");
        fs::create_dir(&destination).unwrap();
        let source = dir.0.join("item.txt");
        fs::write(&source, b"source").unwrap();
        fs::write(destination.join("item.txt"), b"existing").unwrap();
        let Json(result) = files_paste(Json(json!({
            "sources":[source],"dest":destination,"action":"cut"
        })))
        .await
        .unwrap();
        assert_eq!(result["status"], "partial");
        assert_eq!(
            fs::read(destination.join("item.txt")).unwrap(),
            b"existing"
        );
        assert_eq!(fs::read(&source).unwrap(), b"source");
    }

    #[test]
    fn download_addresses_reject_local_private_and_metadata_targets() {
        let restricted = |text: &str| restricted_ip(text.parse().unwrap());
        for address in [
            "127.0.0.1",
            "127.255.255.254",
            "10.0.0.1",
            "172.16.5.4",
            "192.168.1.1",
            "169.254.169.254",
            "0.0.0.0",
            "100.64.0.1",
            "192.0.0.192",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "fd00:ec2::254",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::7f00:1",
        ] {
            assert!(restricted(address), "{address} must be refused");
        }
        for address in ["8.8.8.8", "1.1.1.1", "93.184.216.34", "2606:4700::1111"] {
            assert!(!restricted(address), "{address} must be allowed");
        }
    }

    #[test]
    fn download_urls_allow_only_http_and_https_with_public_literal_hosts() {
        for url in [
            "http://127.0.0.1/file",
            "https://[::1]/file",
            "http://[::ffff:10.0.0.1]/file",
            "http://169.254.169.254/latest/meta-data/",
            "http://0.0.0.0:8080/",
            "http://192.168.0.1/",
            "ftp://example.com/file",
            "file:///etc/passwd",
            "http://[::ffff:192.168.0.1]/",
        ] {
            let url = reqwest::Url::parse(url).unwrap();
            assert!(check_url_literal(&url).is_err(), "{url} must be refused");
        }
        for url in ["http://8.8.8.8/file", "https://[2606:4700::1111]/file"] {
            let url = reqwest::Url::parse(url).unwrap();
            assert!(check_url_literal(&url).is_ok(), "{url} must be allowed");
        }
    }

    #[tokio::test]
    async fn download_hosts_are_checked_before_and_after_redirects() {
        // Literal targets are rejected without any network access.
        for url in [
            "http://127.0.0.1:9/",
            "http://[::1]:9/",
            "http://169.254.169.254/",
        ] {
            let url = reqwest::Url::parse(url).unwrap();
            assert!(check_url_hosts(&url).await.is_err(), "{url} must be refused");
        }
        // Names that resolve to loopback are refused too.
        let url = reqwest::Url::parse("http://localhost:9/").unwrap();
        assert!(check_url_hosts(&url).await.is_err());
        // A redirect target is validated with the same rules as the first URL.
        let base = reqwest::Url::parse("http://8.8.8.8/start").unwrap();
        let next = base.join("http://127.0.0.1/secret").unwrap();
        assert!(check_url_hosts(&next).await.is_err());
        let next = base.join("file:///etc/passwd").unwrap();
        assert!(check_url_hosts(&next).await.is_err());
    }

    #[tokio::test]
    async fn streaming_download_honors_ranges() {
        let dir = TestDir::new();
        let path = dir.0.join("test.txt");
        fs::write(&path, b"0123456789").unwrap();
        let response = download_with_range(path.clone(), Some("bytes=2-5"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes 2-5/10");
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 100)
                .await
                .unwrap()
                .as_ref(),
            b"2345"
        );
        let response = download_with_range(path.clone(), Some("bytes=-3"))
            .await
            .unwrap();
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 100)
                .await
                .unwrap()
                .as_ref(),
            b"789"
        );
        assert!(
            download_with_range(path, Some("bytes=100-200"))
                .await
                .is_err()
        );
    }

    #[test]
    fn tar_gzip_round_trip() {
        let dir = TestDir::new();
        let source = dir.0.join("sample");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("file"), b"gzip round trip").unwrap();
        let output = dir.0.join("sample.tar.gz");
        write_tar(&[source], &output, true, 1).unwrap();
        let dest = dir.0.join("out");
        extract_native(&output, &dest, true).unwrap();
        assert_eq!(
            fs::read(dest.join("sample/file")).unwrap(),
            b"gzip round trip"
        );
    }

    #[tokio::test]
    async fn editor_rename_refuses_nonregular_sources_and_existing_targets() {
        let dir = TestDir::new();
        let root = fs::canonicalize(&dir.0).unwrap();
        let source = root.join("source.txt");
        fs::write(&source, "keep me").unwrap();
        let occupied = root.join("occupied.txt");
        fs::write(&occupied, "do not replace").unwrap();
        let error = files_write(Json(
            json!({"path":source,"content":"new","new_name":"occupied.txt"}),
        ))
        .await
        .unwrap_err();
        assert_eq!(error.0, StatusCode::CONFLICT);
        assert_eq!(fs::read_to_string(&source).unwrap(), "keep me");
        assert_eq!(fs::read_to_string(&occupied).unwrap(), "do not replace");
        let Json(written) = files_write(Json(
            json!({"path":source,"content":"new","new_name":"occupied.txt","overwrite":true}),
        ))
        .await
        .unwrap();
        assert_eq!(written["path"], occupied.to_string_lossy().as_ref());
        assert_eq!(fs::read_to_string(&occupied).unwrap(), "new");

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let link = root.join("link.txt");
            symlink(&occupied, &link).unwrap();
            let error = files_write(Json(
                json!({"path":link,"content":"x","new_name":"moved.txt"}),
            ))
            .await
            .unwrap_err();
            assert_eq!(error.0, StatusCode::BAD_REQUEST);
            assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
            assert!(!root.join("moved.txt").exists());
        }
    }

    #[tokio::test]
    async fn rename_refuses_to_overwrite_an_existing_destination() {
        let dir = TestDir::new();
        let root = fs::canonicalize(&dir.0).unwrap();
        let source = root.join("source.txt");
        fs::write(&source, "source").unwrap();
        let occupied = root.join("occupied.txt");
        fs::write(&occupied, "destination").unwrap();
        let error = files_rename(Json(
            json!({"old_path":source,"new_name":"occupied.txt"}),
        ))
        .await
        .unwrap_err();
        assert_eq!(error.0, StatusCode::CONFLICT);
        assert!(error.1.contains("already exists"), "{}", error.1);
        assert_eq!(fs::read_to_string(&source).unwrap(), "source");
        assert_eq!(fs::read_to_string(&occupied).unwrap(), "destination");
        let Json(renamed) = files_rename(Json(
            json!({"old_path":source,"new_name":"free.txt"}),
        ))
        .await
        .unwrap();
        assert_eq!(renamed["new_path"], root.join("free.txt").to_string_lossy().as_ref());
        assert!(!source.exists());
    }

    #[test]
    fn delete_refuses_filesystem_roots_and_the_data_folder() {
        let dir = TestDir::new();
        let root = fs::canonicalize(&dir.0).unwrap();
        let data = root.join("data");
        fs::create_dir_all(data.join("child")).unwrap();
        for path in [PathBuf::from("/"), root.clone()] {
            let error = removable(&path, &data).unwrap_err();
            assert_eq!(error.0, StatusCode::BAD_REQUEST);
            assert!(error.1.contains("root") || error.1.contains("data"), "{}", error.1);
        }
        let error = removable(&data, &data).unwrap_err();
        assert_eq!(error.0, StatusCode::BAD_REQUEST);
        assert!(error.1.contains("data folder"), "{}", error.1);
        assert!(data.exists());
        let normal = root.join("normal");
        fs::write(&normal, "x").unwrap();
        assert!(removable(&normal, &data).is_ok());
        assert!(removable(&data.join("child"), &data).is_ok());
    }

    #[tokio::test]
    async fn upload_destination_is_required_and_must_be_an_existing_folder() {
        let dir = TestDir::new();
        assert!(validate_upload_destination(&dir.0).await.is_ok());
        let file = dir.0.join("file");
        fs::write(&file, "x").unwrap();
        let error = validate_upload_destination(&file).await.unwrap_err();
        assert_eq!(error.0, StatusCode::BAD_REQUEST);
        assert!(error.1.contains("not a folder"), "{}", error.1);
        let error = validate_upload_destination(&dir.0.join("missing"))
            .await
            .unwrap_err();
        assert_eq!(error.0, StatusCode::BAD_REQUEST);
        assert!(error.1.contains("does not exist"), "{}", error.1);
    }

    #[test]
    fn nfc_matching_composes_vietnamese_and_latin_marks() {
        // "tệp" composed, and the same text decomposed (e + dot below + circumflex).
        let composed = "tệp";
        let decomposed = "te\u{323}\u{302}p";
        assert_eq!(nfc(decomposed), composed);
        assert_eq!(nfc(composed), composed);
        assert_eq!(nfc("Tiếng Việt"), nfc("Tie\u{302}\u{301}ng Vie\u{323}\u{302}t"));
        assert!(name_matches("BÀI TỆP.TXT", &nfc(decomposed).to_lowercase()));
        assert!(name_matches("cafe\u{301}.txt", "café"));
        assert!(!name_matches("notes.md", "txt"));
        // Characters outside the embedded table are preserved unchanged.
        assert_eq!(nfc("ファイル 🗂"), "ファイル 🗂");
    }

    #[test]
    fn search_walks_subfolders_with_a_depth_cap() {
        let dir = TestDir::new();
        let root = fs::canonicalize(&dir.0).unwrap();
        fs::write(root.join("top.txt"), "top").unwrap();
        // A nested match three levels down is still found.
        let mut nested = root.clone();
        for level in 0..3 {
            nested = nested.join(format!("level{level}"));
            fs::create_dir(&nested).unwrap();
        }
        fs::write(nested.join("deep-needle.txt"), "deep").unwrap();
        // A folder beyond the depth cap is not descended into.
        let mut too_deep = root.clone();
        for level in 0..=SEARCH_MAX_DEPTH {
            too_deep = too_deep.join(format!("d{level}"));
            fs::create_dir(&too_deep).unwrap();
        }
        fs::write(too_deep.join("hidden-needle.txt"), "hidden").unwrap();

        let found = search_tree(&root, "needle");
        let names: Vec<_> = found["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(names, ["deep-needle.txt"]);
        assert_eq!(found["truncated"], false);

        // An empty keyword behaves like list: every entry in the walked tree.
        let all = search_tree(&root, "");
        assert!(all["items"].as_array().unwrap().len() >= 2);
        assert!(
            all["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["name"] == "top.txt")
        );
    }

    #[test]
    fn search_stops_at_the_entry_cap() {
        let dir = TestDir::new();
        let root = fs::canonicalize(&dir.0).unwrap();
        for index in 0..SEARCH_MAX_ENTRIES + 10 {
            fs::write(root.join(format!("file-{index}")), "").unwrap();
        }
        let found = search_tree(&root, "");
        assert_eq!(found["items"].as_array().unwrap().len(), SEARCH_MAX_ENTRIES);
        assert_eq!(found["truncated"], true);
        assert_eq!(found["limit"], SEARCH_MAX_ENTRIES);
    }

    #[test]
    fn extraction_estimate_uses_uncompressed_metadata() {
        let dir = TestDir::new();
        let payload = vec![b'a'; 64 * 1024];
        let source = dir.0.join("payload.bin");
        fs::write(&source, &payload).unwrap();

        // A zip of highly compressible data is tiny on disk but expands to the payload.
        let zip = dir.0.join("bomb.zip");
        write_zip(std::slice::from_ref(&source), &zip, 9).unwrap();
        let compressed = fs::metadata(&zip).unwrap().len();
        let estimated = archive_uncompressed_size(&zip).unwrap();
        assert!(estimated >= payload.len() as u64, "{estimated}");
        assert!(estimated > compressed, "{estimated} vs {compressed}");

        // Same guarantee for tar and tar.gz (the gzip stream hides the tar sizes).
        for (name, gzip) in [("bomb.tar", false), ("bomb.tar.gz", true)] {
            let archive = dir.0.join(name);
            write_tar(std::slice::from_ref(&source), &archive, gzip, 9).unwrap();
            assert!(archive_uncompressed_size(&archive).unwrap() >= payload.len() as u64);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn properties_describe_symlink_itself_with_target_details() {
        use std::os::unix::fs::symlink;
        let dir = TestDir::new();
        let root = fs::canonicalize(&dir.0).unwrap();
        let file = root.join("target.txt");
        fs::write(&file, "hello").unwrap();
        let link = root.join("link.txt");
        symlink(&file, &link).unwrap();
        let broken = root.join("broken");
        symlink(root.join("missing"), &broken).unwrap();

        let Json(properties) = files_properties(Json(json!({"path":link}))).await.unwrap();
        let properties = &properties["properties"];
        assert_eq!(properties["is_symlink"], true);
        assert_eq!(properties["is_file"], false, "lstat describes the link");
        assert_eq!(properties["is_dir"], false);
        assert_eq!(properties["link_target"], file.to_string_lossy().as_ref());
        assert_eq!(properties["target"]["exists"], true);
        assert_eq!(properties["target"]["is_file"], true);
        assert_eq!(properties["target"]["size"], 5);
        assert_eq!(properties["target"]["path"], file.to_string_lossy().as_ref());

        let Json(broken_properties) = files_properties(Json(json!({"path":broken})))
            .await
            .unwrap();
        let broken_properties = &broken_properties["properties"];
        assert_eq!(broken_properties["is_symlink"], true);
        assert_eq!(broken_properties["target"]["exists"], false);

        // A regular file is not a link and has no target section.
        let Json(regular) = files_properties(Json(json!({"path":file}))).await.unwrap();
        let regular = &regular["properties"];
        assert_eq!(regular["is_symlink"], false);
        assert_eq!(regular["is_file"], true);
        assert!(regular.get("target").is_none());
    }
}
