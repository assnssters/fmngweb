//! Streaming downloads and atomic writes shared by independent web features.
use crate::ApiError;
use axum::{
    body::Body,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

fn bad(message: impl ToString) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, message.to_string())
}
fn err(message: impl ToString) -> ApiError {
    ApiError(StatusCode::INTERNAL_SERVER_ERROR, message.to_string())
}
struct TempFile(PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
/// Staged copy or directory that is discarded unless it was renamed into place.
struct TempPath(PathBuf);
impl Drop for TempPath {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0).or_else(|_| fs::remove_dir_all(&self.0));
    }
}

#[cfg(any(winmng_feature = "modules", all(test, winmng_feature = "files")))]
pub(crate) async fn stream_download(path: PathBuf) -> Result<Response, ApiError> {
    download_with_range(path, None).await
}

fn percent_filename(name: &str) -> String {
    name.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// Reject pipes/devices before opening and recheck the opened handle. Unix
/// nonblocking mode prevents a path swapped to a FIFO from occupying a worker
/// indefinitely between the metadata check and open.
pub(crate) async fn open_regular_file(path: &Path) -> Result<tokio::fs::File, ApiError> {
    if !tokio::fs::metadata(path).await?.is_file() {
        return Err(bad("Not a regular file"));
    }
    let mut options = tokio::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NONBLOCK);
    let file = options.open(path).await?;
    if !file.metadata().await?.is_file() {
        return Err(bad("Not a regular file"));
    }
    Ok(file)
}

pub(crate) async fn download_with_range(
    path: PathBuf,
    range: Option<&str>,
) -> Result<Response, ApiError> {
    let mut file = open_regular_file(&path).await?;
    let meta = file.metadata().await?;
    let size = meta.len();
    let (start, length, partial) = if let Some(range) = range {
        let invalid = || {
            ApiError(
                StatusCode::RANGE_NOT_SATISFIABLE,
                format!("Invalid byte range for {size} byte file"),
            )
        };
        let (a, b) = range
            .strip_prefix("bytes=")
            .and_then(|r| r.split_once('-'))
            .ok_or_else(invalid)?;
        let (start, end) = if a.is_empty() {
            let suffix = b.parse::<u64>().map_err(|_| invalid())?;
            if suffix == 0 || size == 0 {
                return Err(invalid());
            }
            (size.saturating_sub(suffix), size - 1)
        } else {
            let start = a.parse::<u64>().map_err(|_| invalid())?;
            let end = if b.is_empty() {
                size.saturating_sub(1)
            } else {
                b.parse::<u64>()
                    .map_err(|_| invalid())?
                    .min(size.saturating_sub(1))
            };
            if start >= size || end < start {
                return Err(invalid());
            }
            (start, end)
        };
        (start, end - start + 1, true)
    } else {
        (0, size, false)
    };
    if start != 0 {
        file.seek(std::io::SeekFrom::Start(start)).await?;
    }
    let mut response = Body::from_stream(ReaderStream::with_capacity(file.take(length), 64 * 1024))
        .into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&length.to_string()).map_err(|e| err(e.to_string()))?,
    );
    let filename = path.file_name().unwrap_or_default().to_string_lossy();
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!(
            "attachment; filename*=UTF-8''{}",
            percent_filename(&filename)
        ))
        .map_err(|e| bad(e.to_string()))?,
    );
    if partial {
        headers.insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {start}-{}/{size}", start + length - 1))
                .map_err(|e| err(e.to_string()))?,
        );
        *response.status_mut() = StatusCode::PARTIAL_CONTENT;
    }
    Ok(response)
}

/// Recursively copy regular files and directories without following links or copying into itself.
///
/// The copy is staged in a temporary sibling of `destination` and renamed into
/// place only after it fully succeeds. On any error the stage is removed and the
/// source (and an existing destination) are left untouched.
pub(crate) fn copy_path(source: &Path, destination: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(source)?;
    if meta.file_type().is_symlink() {
        return Err(io::Error::other("Copying symbolic links is not supported"));
    }
    let source_abs = fs::canonicalize(source)?;
    let dest_parent = destination.parent().unwrap_or_else(|| Path::new("."));
    let dest_name = destination
        .file_name()
        .ok_or_else(|| io::Error::other("Invalid destination"))?;
    let dest_abs = fs::canonicalize(dest_parent)?.join(dest_name);
    if dest_abs == source_abs || (meta.is_dir() && dest_abs.starts_with(&source_abs)) {
        return Err(io::Error::other("Cannot copy a path into itself"));
    }
    if let Ok(target_meta) = fs::symlink_metadata(destination) {
        if target_meta.file_type().is_symlink() {
            return Err(io::Error::other("Destination is a symbolic link"));
        }
        if meta.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Destination directory exists",
            ));
        }
    }
    if !meta.is_file() && !meta.is_dir() {
        return Err(io::Error::other("Not a regular file or directory"));
    }
    let stage = TempPath(dest_parent.join(format!(".winmng-copy-{}", crate::random_id())));
    if meta.is_file() {
        fs::copy(source, &stage.0)?;
        move_replace(&stage.0, destination)?;
        return Ok(());
    }
    fs::create_dir(&stage.0)?;
    let mut pending = vec![(source.to_path_buf(), stage.0.clone())];
    while let Some((src, dst)) = pending.pop() {
        for entry in fs::read_dir(&src)? {
            let entry = entry?;
            let meta = fs::symlink_metadata(entry.path())?;
            let dest = dst.join(entry.file_name());
            if meta.file_type().is_symlink() {
                return Err(io::Error::other("Copying symbolic links is not supported"));
            }
            if meta.is_dir() {
                fs::create_dir(&dest)?;
                pending.push((entry.path(), dest));
            } else if meta.is_file() {
                fs::copy(entry.path(), dest)?;
            } else {
                return Err(io::Error::other("Cannot copy a special file"));
            }
        }
        fs::set_permissions(&dst, fs::metadata(&src)?.permissions())?;
    }
    fs::rename(&stage.0, destination)?;
    Ok(())
}

async fn rename_replace(source: &Path, destination: &Path) -> std::io::Result<()> {
    #[cfg(not(windows))]
    {
        tokio::fs::rename(source, destination).await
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
/// Rename a completed stage into place, replacing an existing regular file.
fn move_replace(source: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(not(windows))]
    {
        fs::rename(source, destination)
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
        if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), 0x1 | 0x8) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

pub(crate) async fn replace_file(source: &Path, destination: &Path) -> Result<(), ApiError> {
    let permissions = match tokio::fs::metadata(destination).await {
        Ok(metadata) if metadata.is_file() => Some(metadata.permissions()),
        Ok(_) => return Err(bad("destination must be a regular file")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    // Atomic saves and uploads must not remove executable bits from an existing
    // native entry, nor expose a partially copied file on a different volume.
    if let Some(permissions) = permissions.as_ref() {
        tokio::fs::set_permissions(source, permissions.clone()).await?;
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
        tokio::fs::copy(source, &stage.0).await?;
        if let Some(permissions) = permissions {
            tokio::fs::set_permissions(&stage.0, permissions).await?;
        }
        rename_replace(&stage.0, destination).await?;
        tokio::fs::remove_file(source).await?;
    }
    Ok(())
}
