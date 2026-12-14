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
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const EDIT_LIMIT: u64 = 16 * 1024 * 1024;
const MAX_TASKS: usize = 128;
const MAX_ACTIVE_TASKS: usize = 8;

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
            client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(15))
                .timeout(Duration::from_secs(300))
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
    Ok(native_path(required(data, key)?))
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
            items.push(
                json!({"name":entry.file_name().to_string_lossy(),"is_dir":kind.is_dir(),"is_file":kind.is_file(),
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

async fn files_search(Json(data): Json<Value>) -> Result<Json<Value>, ApiError> {
    let path = native_path(data["path"].as_str().unwrap_or(DEFAULT_PATH));
    let keyword = data["keyword"].as_str().unwrap_or("").trim().to_lowercase();
    blocking(move || {
        let path = fs::canonicalize(path)?;
        let mut result = list_directory(&path)?;
        result["path"] = json!(client_path(&path));
        if let Some(items) = result["items"].as_array_mut() {
            items.retain(|item| {
                !keyword.is_empty()
                    && item["name"]
                        .as_str()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(&keyword)
            });
        }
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

async fn files_upload(
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> Result<Json<Value>, ApiError> {
    tokio::fs::create_dir_all(&state.files.upload_dir).await?;
    let mut dest = native_path(DEFAULT_PATH);
    let mut pending = Vec::new();
    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|e| bad(e.to_string()))?
    {
        match field.name().unwrap_or("") {
            "path" => {
                let mut bytes = Vec::new();
                while let Some(chunk) = field.chunk().await.map_err(|e| bad(e.to_string()))? {
                    if bytes.len() + chunk.len() > 32 * 1024 {
                        return Err(bad("Path is too long"));
                    }
                    bytes.extend_from_slice(&chunk);
                }
                dest = native_path(std::str::from_utf8(&bytes).map_err(|e| bad(e.to_string()))?);
            }
            "files" => {
                if pending.len() >= 1024 {
                    return Err(bad("Too many files in one upload"));
                }
                let name = field.file_name().unwrap_or("").to_string();
                safe_child(Path::new("."), &name)?;
                let temp = TempUpload(state.files.upload_dir.join(crate::random_id()));
                let mut file = tokio::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&temp.0)
                    .await?;
                while let Some(chunk) = field.chunk().await.map_err(|e| bad(e.to_string()))? {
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
    if !tokio::fs::metadata(&dest).await?.is_dir() {
        return Err(bad("Destination is not a folder"));
    }
    let mut uploaded = Vec::new();
    let mut errors = Vec::new();
    for (name, temp) in pending {
        let target = safe_child(&dest, &name)?;
        let result = async {
            // Stage on the destination filesystem, then atomically replace the requested name.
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

async fn files_delete(Json(data): Json<Value>) -> Result<Json<Value>, ApiError> {
    let paths = paths_from(&data, "paths")?;
    blocking(move || {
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
        let meta = fs::metadata(&path)?;
        let (total, free) = disk_space(&path);
        let permissions = permissions(&path,&meta);
        Ok(Json(json!({"status":"ok","properties":{
            "path":client_path(&path),"name":path.file_name().unwrap_or(path.as_os_str()).to_string_lossy(),
            "is_dir":meta.is_dir(),"size":folder_size(&path)?,"created":timestamp(meta.created()),
            "modified":timestamp(meta.modified()),"readonly":!permissions["write"].as_bool().unwrap_or(false),
            "permissions":permissions,"disk":{"free":free,"total":total}
        }})))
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
    Ok(Json(
        json!({"content":String::from_utf8_lossy(&bytes),"size":bytes.len()}),
    ))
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
        for source in sources {
            let filename = source
                .file_name()
                .ok_or_else(|| bad("Cannot paste filesystem root"))?;
            let target = destination.join(filename);
            if cut {
                match fs::rename(&source, &target) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
                        copy_path(&source, &target)?;
                        remove_path(&source)?;
                    }
                    Err(e) => return Err(e.into()),
                }
            } else {
                copy_path(&source, &target)?;
            }
        }
        Ok(Json(json!({"status":"ok"})))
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
    blocking(move || {
        extract_zip(&source, &destination, true).map_err(err)?;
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
        for source in sources_for_size {
            needed = needed.saturating_add(folder_size(&source)?);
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
                        let mut command = std::process::Command::new(seven);
                        command.args(["a", "-y", "-bd", "-bso0", "-bse0", "-mmt=1"]);
                        // LZMA's level-9 default dictionary can consume hundreds of MiB.
                        if ["7z", "xz"].contains(&kind) {
                            command.arg("-md=16m");
                        }
                        let status = command
                            .arg(format!("-t{kind}"))
                            .arg(format!("-mx={level}"))
                            .arg(&output)
                            .arg("--")
                            .args(&sources)
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null())
                            .status()
                            .map_err(|e| e.to_string())?;
                        if status.success() {
                            Ok(())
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

async fn files_wget(
    State(state): State<AppState>,
    Json(data): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let url = reqwest::Url::parse(required(&data, "url")?).map_err(|e| bad(e.to_string()))?;
    if !["http", "https"].contains(&url.scheme()) {
        return Err(bad("Only HTTP and HTTPS URLs are supported"));
    }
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
            let response = files
                .client
                .get(url)
                .send()
                .await
                .map_err(|e| e.to_string())?
                .error_for_status()
                .map_err(|e| e.to_string())?;
            let total = response.content_length().unwrap_or(0);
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
                output_file
                    .write_all(&chunk)
                    .await
                    .map_err(|e| e.to_string())?;
                downloaded = downloaded.saturating_add(chunk.len() as u64);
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
}
