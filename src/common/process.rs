//! Commands with bounded output, concurrency and descendant cleanup.
#[cfg(windows)]
use super::windows_job;
use crate::ApiError;
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt};

const MAX_INPUT_BYTES: usize = 64 * 1024;
pub(crate) const COMMAND_OUTPUT_BYTES: usize = 512 * 1024;
static EXEC_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);

fn error(status: StatusCode, message: impl ToString) -> ApiError {
    ApiError(status, message.to_string())
}
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn default_shell() -> std::ffi::OsString {
    #[cfg(windows)]
    {
        std::env::var_os("COMSPEC")
            .filter(|shell| !shell.is_empty())
            .unwrap_or_else(|| "cmd.exe".into())
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("SHELL")
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "sh".into())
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
pub(crate) async fn execute_command(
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
        if let Some(context) = crate::windows_installer::shell_context() {
            process.env("WINMNG_INSTALL_CONTEXT", context);
        }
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
    let job = {
        match windows_job::Job::assign(child.raw_handle().expect("newly spawned Windows process")) {
            Ok(job) => Some(job),
            // Short commands can exit between CreateProcess and assignment.
            // Their redirected output and exit status still need collecting.
            Err(_) if child.try_wait()?.is_some() => None,
            Err(err) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err(err.into());
            }
        }
    };
    #[cfg(unix)]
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
            if let Some(job) = &job {
                job.terminate();
            }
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
        if let Some(job) = &job {
            job.terminate();
        }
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

#[cfg(test)]
mod tests {
    #[test]
    fn windows_command_children_receive_installer_context_before_spawn() {
        let setup = include_str!("process.rs")
            .split_once("let mut process =")
            .unwrap()
            .1
            .split_once("let mut child =")
            .unwrap()
            .0
            .split_whitespace()
            .collect::<String>();
        assert!(setup.contains("#[cfg(windows)]{"));
        assert!(setup.contains("ifletSome(context)=crate::windows_installer::shell_context(){process.env(\"WINMNG_INSTALL_CONTEXT\",context);}"));
    }
}
