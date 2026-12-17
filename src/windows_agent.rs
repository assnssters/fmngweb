//! Windows logon-session discovery and owned agent processes.
//! Agents are started only with the target user's primary token; only processes
//! launched by this server are terminated during shutdown.
use serde::{Deserialize, Serialize};
#[cfg(winmng_feature = "monitor")]
use serde_json::Value;

/// Runtime identity information used by installers and diagnostics.
///
/// Service installation itself is deliberately kept in the Windows installer
/// (where SCM can report the real error). This structure lets callers decide
/// whether a local-system attempt is appropriate without guessing from a
/// command-line flag.
#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ServiceIdentity {
    pub account: String,
    pub is_admin: bool,
    pub running_as_system: bool,
    pub local_system_available: bool,
    pub recommended_account: String,
}

#[allow(dead_code)]
pub fn service_identity() -> ServiceIdentity {
    #[cfg(windows)]
    {
        native::service_identity()
    }
    #[cfg(not(windows))]
    {
        let account = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_else(|_| "unknown".into());
        ServiceIdentity {
            account,
            is_admin: false,
            running_as_system: false,
            // LocalSystem is a Windows service account; exposing false on
            // Unix prevents a caller from accidentally assuming it exists.
            local_system_available: false,
            recommended_account: "current-user".into(),
        }
    }
}

#[cfg(winmng_feature = "monitor")]
pub fn sessions() -> Vec<Value> {
    #[cfg(windows)]
    {
        native::sessions()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}
#[cfg(winmng_feature = "monitor")]
pub fn own_session_id() -> u32 {
    #[cfg(windows)]
    {
        native::own_session_id()
    }
    #[cfg(not(windows))]
    {
        0
    }
}
/// A session is controllable when it still has a logged-in user. Disconnected
/// and idle sessions are valid remote targets: their desktop still exists even
/// though nobody is sitting at the console. Down/init sessions never do.
#[cfg(winmng_feature = "monitor")]
pub fn session_controllable(session: &Value) -> bool {
    session["user"]
        .as_str()
        .is_some_and(|user| !user.is_empty())
        && matches!(session["state"].as_u64(), Some(0 | 1 | 3 | 4 | 5))
}

#[cfg(winmng_feature = "monitor")]
pub fn ensure_agent(session_id: u32, token: &str, port: u16) -> Result<(), String> {
    #[cfg(windows)]
    {
        native::ensure_agent(session_id, token, port)
    }
    #[cfg(not(windows))]
    {
        let _ = (session_id, token, port);
        Err("Windows session agents are unavailable on this operating system".into())
    }
}
#[cfg(winmng_feature = "monitor")]
pub fn stop_agents() {
    #[cfg(windows)]
    {
        native::stop_agents()
    }
}

#[cfg(all(windows, winmng_feature = "monitor"))]
pub async fn smoke_session_agent(
    session_id: u32,
    report_path: &std::path::Path,
) -> Result<(), String> {
    fn report(path: &std::path::Path, message: &str) {
        use std::io::Write;
        println!("{message}");
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(file, "{message}");
        }
    }
    if !native::current_process_is_system() {
        report(report_path, "Smoke manager identity is not LocalSystem");
        return Err("Session-agent smoke must run as LocalSystem".into());
    }
    if session_id == 0 || session_id == native::own_session_id() {
        let message = format!(
            "Smoke target session {session_id} must differ from manager session {}",
            native::own_session_id()
        );
        report(report_path, &message);
        return Err(message);
    }
    for line in native::session_launch_diagnostics(session_id) {
        report(report_path, &line);
    }
    let token = crate::random_id();
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))
        .map_err(|error| format!("Allocate smoke agent port: {error}"))?;
    let port = listener
        .local_addr()
        .map_err(|error| format!("Read smoke agent port: {error}"))?
        .port();
    drop(listener);
    report(
        report_path,
        &format!(
            "Session-agent smoke: LocalSystem session {}, target session {session_id}, port {port}",
            native::own_session_id()
        ),
    );

    let result = async {
        if let Err(error) = native::ensure_agent(session_id, &token, port) {
            report(report_path, &format!("ensure_agent failed: {error}"));
            return Err(error);
        }
        report(
            report_path,
            "ensure_agent returned success; waiting for authenticated agent health",
        );
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_millis(400))
            .build()
            .map_err(|error| format!("Build smoke health client: {error}"))?;
        for _ in 0..40 {
            if client
                .get(format!("http://127.0.0.1:{port}/health"))
                .header("X-Winmng-Agent-Token", &token)
                .send()
                .await
                .is_ok_and(|response| response.status() == reqwest::StatusCode::NO_CONTENT)
            {
                report(
                    report_path,
                    &format!("Session-agent smoke passed: target session {session_id}, HTTP 204"),
                );
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let message = format!(
            "Session agent started for session {session_id} but did not return authenticated HTTP 204"
        );
        report(report_path, &message);
        Err(message)
    }
    .await;
    native::stop_agents();
    result
}

/// Relaunch with the user's UAC consent if this process is not elevated.
pub fn elevate(root: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    {
        native::elevate(root).map_err(Into::into)
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        Err("--admin requires Windows; on Unix start the program with the desired account".into())
    }
}

/// An already elevated Windows manager runs as LocalSystem when Windows permits
/// it. Ordinary users never receive a UAC prompt from this automatic path.
/// `true` means the owned replacement has completed and the caller should exit.
pub async fn automatic_system(root: &std::path::Path) -> Result<bool, Box<dyn std::error::Error>> {
    #[cfg(windows)]
    {
        let root = root.to_owned();
        tokio::task::spawn_blocking(move || native::automatic_system(&root))
            .await?
            .map_err(Into::into)
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        Ok(false)
    }
}

/// Tell the elevated launcher that the replacement has opened its listener.
pub fn notify_ready() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    native::notify_ready().map_err(std::io::Error::other)?;
    Ok(())
}

/// A token-launched child attaches to the invoking console so terminal output,
/// password prompts, and Ctrl+C keep using the user's existing console.
#[cfg(windows)]
pub fn attach_parent_console() {
    native::prepare_process_environment();
}

#[cfg(any(windows, test))]
fn system_arguments(args: impl IntoIterator<Item = String>, root: &str) -> String {
    let mut filtered = Vec::new();
    let mut args = args.into_iter();
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--admin" => {}
            "--root" => {
                let _ = args.next();
            }
            _ => filtered.push(argument),
        }
    }
    filtered.extend(["--root".into(), root.into()]);
    filtered
        .iter()
        .map(|argument| quote_argument(argument))
        .collect::<Vec<_>>()
        .join(" ")
}
#[cfg(any(windows, test))]
fn quote_argument(arg: &str) -> String {
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
            continue;
        }
        if ch == '"' {
            out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
            out.push('"');
        } else {
            out.extend(std::iter::repeat_n('\\', backslashes));
            out.push(ch);
        }
        backslashes = 0;
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

#[cfg(any(windows, test))]
fn redirected_stdio_handles(value: &str) -> Option<[usize; 3]> {
    let values = value
        .split(',')
        .map(str::parse::<usize>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let handles: [usize; 3] = values.try_into().ok()?;
    // Zero means the console owns this stream. INVALID_HANDLE_VALUE must never
    // be mistaken for a pipe/file to duplicate from the launcher.
    handles
        .iter()
        .all(|handle| *handle != usize::MAX)
        .then_some(handles)
}

#[cfg(windows)]
mod native {
    #[cfg(winmng_feature = "monitor")]
    use serde_json::{Value, json};
    use std::sync::{Mutex, OnceLock};
    #[cfg(winmng_feature = "monitor")]
    use std::{
        collections::HashMap,
        sync::atomic::{AtomicBool, Ordering},
    };
    use std::{ffi::c_void, ptr::null_mut};
    use std::{
        mem::{size_of, zeroed},
        ptr::null,
    };
    type Handle = *mut c_void;
    #[cfg(winmng_feature = "monitor")]
    #[repr(C)]
    struct WtsSession {
        id: u32,
        station: *mut u16,
        state: u32,
    }
    #[repr(C)]
    struct Luid {
        low: u32,
        high: i32,
    }
    #[repr(C)]
    struct Privileges {
        count: u32,
        luid: Luid,
        attributes: u32,
    }
    #[repr(C)]
    struct StartupInfo {
        cb: u32,
        reserved: *mut u16,
        desktop: *mut u16,
        title: *mut u16,
        x: u32,
        y: u32,
        x_size: u32,
        y_size: u32,
        x_chars: u32,
        y_chars: u32,
        fill: u32,
        flags: u32,
        show: u16,
        reserved2_size: u16,
        reserved2: *mut u8,
        input: Handle,
        output: Handle,
        error: Handle,
    }
    #[repr(C)]
    struct ProcessInfo {
        process: Handle,
        thread: Handle,
        pid: u32,
        tid: u32,
    }
    #[repr(C)]
    struct ProcessEntry {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        priority: i32,
        flags: u32,
        executable: [u16; 260],
    }
    #[repr(C)]
    struct TokenUser {
        sid: *mut c_void,
        attributes: u32,
    }
    struct OwnedHandle(Handle);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> Handle;
        fn GetCurrentProcessId() -> u32;
        fn ProcessIdToSessionId(pid: u32, sid: *mut u32) -> i32;
        fn GetLastError() -> u32;
        fn SetLastError(error: u32);
        fn CloseHandle(h: Handle) -> i32;
        fn GetExitCodeProcess(h: Handle, code: *mut u32) -> i32;
        fn TerminateProcess(h: Handle, code: u32) -> i32;
        fn ResumeThread(thread: Handle) -> u32;
        fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
        fn WaitForMultipleObjects(
            count: u32,
            handles: *const Handle,
            all: i32,
            milliseconds: u32,
        ) -> u32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
        fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
        fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
        fn CreateEventW(
            attributes: *mut c_void,
            manual: i32,
            initial: i32,
            name: *const u16,
        ) -> Handle;
        fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> Handle;
        fn SetEvent(event: Handle) -> i32;
        fn AttachConsole(pid: u32) -> i32;
        fn GetStdHandle(kind: u32) -> Handle;
        fn SetStdHandle(kind: u32, handle: Handle) -> i32;
        fn GetConsoleMode(handle: Handle, mode: *mut u32) -> i32;
        fn DuplicateHandle(
            source_process: Handle,
            source: Handle,
            target_process: Handle,
            target: *mut Handle,
            access: u32,
            inherit: i32,
            options: u32,
        ) -> i32;
    }
    #[cfg(winmng_feature = "monitor")]
    #[link(name = "wtsapi32")]
    unsafe extern "system" {
        fn WTSEnumerateSessionsW(
            server: Handle,
            reserved: u32,
            version: u32,
            info: *mut *mut WtsSession,
            count: *mut u32,
        ) -> i32;
        fn WTSQuerySessionInformationW(
            server: Handle,
            sid: u32,
            class: i32,
            buffer: *mut *mut u16,
            bytes: *mut u32,
        ) -> i32;
        fn WTSFreeMemory(p: *mut c_void);
        fn WTSQueryUserToken(sid: u32, token: *mut Handle) -> i32;
    }
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn GetUserNameW(name: *mut u16, size: *mut u32) -> i32;
    }
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
        fn LookupPrivilegeValueW(system: *const u16, name: *const u16, luid: *mut Luid) -> i32;
        fn AdjustTokenPrivileges(
            token: Handle,
            disable: i32,
            new: *const Privileges,
            len: u32,
            previous: *mut c_void,
            returned: *mut u32,
        ) -> i32;
        fn DuplicateTokenEx(
            token: Handle,
            access: u32,
            attributes: *mut c_void,
            level: i32,
            kind: i32,
            new: *mut Handle,
        ) -> i32;
        fn GetTokenInformation(
            token: Handle,
            class: u32,
            data: *mut c_void,
            length: u32,
            returned: *mut u32,
        ) -> i32;
        fn SetTokenInformation(token: Handle, class: u32, data: *const c_void, length: u32) -> i32;
        fn IsWellKnownSid(sid: *mut c_void, kind: u32) -> i32;
        fn CreateProcessWithTokenW(
            token: Handle,
            logon_flags: u32,
            app: *const u16,
            cmd: *mut u16,
            flags: u32,
            environment: *mut c_void,
            dir: *const u16,
            startup: *const StartupInfo,
            process: *mut ProcessInfo,
        ) -> i32;
        fn CreateProcessAsUserW(
            token: Handle,
            app: *const u16,
            cmd: *mut u16,
            process_attrs: *mut c_void,
            thread_attrs: *mut c_void,
            inherit: i32,
            flags: u32,
            env: *mut c_void,
            dir: *const u16,
            startup: *const StartupInfo,
            process: *mut ProcessInfo,
        ) -> i32;
    }
    #[cfg(winmng_feature = "monitor")]
    #[link(name = "userenv")]
    unsafe extern "system" {
        fn CreateEnvironmentBlock(env: *mut *mut c_void, token: Handle, inherit: i32) -> i32;
        fn DestroyEnvironmentBlock(env: *mut c_void) -> i32;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn IsUserAnAdmin() -> i32;
        fn ShellExecuteW(
            window: Handle,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show: i32,
        ) -> Handle;
    }
    pub fn elevate(root: &std::path::Path) -> Result<(), String> {
        if unsafe { IsUserAnAdmin() } != 0 {
            return Ok(());
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let args = super::system_arguments(std::env::args().skip(1), &root.to_string_lossy());
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        let result = unsafe {
            ShellExecuteW(
                null_mut(),
                wide("runas").as_ptr(),
                wide(&exe.to_string_lossy()).as_ptr(),
                wide(&args).as_ptr(),
                wide(&cwd.to_string_lossy()).as_ptr(),
                1,
            )
        };
        if result as isize <= 32 {
            return Err(format!(
                "Administrator relaunch was declined or failed (ShellExecuteW {})",
                result as isize
            ));
        }
        std::process::exit(0)
    }

    fn is_system_token(token: Handle) -> bool {
        // A SID check also works on localized Windows installations and cannot
        // confuse a user named "SYSTEM" with the actual S-1-5-18 account.
        let mut data = [0usize; 64];
        let mut length = 0;
        unsafe {
            GetTokenInformation(
                token,
                1,
                data.as_mut_ptr().cast(),
                size_of_val(&data) as u32,
                &mut length,
            ) != 0
                && IsWellKnownSid((*data.as_ptr().cast::<TokenUser>()).sid, 22) != 0
        }
    }

    fn system_token() -> Result<OwnedHandle, String> {
        unsafe {
            enable_privilege("SeDebugPrivilege");
        }
        let snapshot = unsafe { CreateToolhelp32Snapshot(2, 0) };
        if snapshot as isize == -1 {
            return Err(last_error("CreateToolhelp32Snapshot"));
        }
        let snapshot = OwnedHandle(snapshot);
        let mut entry: ProcessEntry = unsafe { zeroed() };
        entry.size = size_of::<ProcessEntry>() as u32;
        let mut candidates = Vec::new();
        let current = own_session_id();
        let mut next = unsafe { Process32FirstW(snapshot.0, &mut entry) };
        while next != 0 {
            let end = entry
                .executable
                .iter()
                .position(|ch| *ch == 0)
                .unwrap_or(entry.executable.len());
            let name = String::from_utf16_lossy(&entry.executable[..end]);
            if ["winlogon.exe", "services.exe", "wininit.exe"]
                .iter()
                .any(|candidate| name.eq_ignore_ascii_case(candidate))
            {
                let mut session = u32::MAX;
                unsafe {
                    ProcessIdToSessionId(entry.pid, &mut session);
                }
                // Prefer winlogon in the caller's session. services.exe and
                // wininit.exe only exist in session 0 and would strand an
                // elevated handoff away from the interactive desktop.
                let priority =
                    u8::from(!(name.eq_ignore_ascii_case("winlogon.exe") && session == current));
                candidates.push((priority, entry.pid));
            }
            next = unsafe { Process32NextW(snapshot.0, &mut entry) };
        }
        drop(snapshot);
        candidates.sort_by_key(|candidate| candidate.0);
        for (_, pid) in candidates {
            let process = unsafe { OpenProcess(0x1000, 0, pid) };
            if process.is_null() {
                continue;
            }
            let process = OwnedHandle(process);
            let mut token = null_mut();
            if unsafe { OpenProcessToken(process.0, 8 | 2, &mut token) } != 0 {
                let token = OwnedHandle(token);
                if is_system_token(token.0) {
                    let mut primary = null_mut();
                    if unsafe {
                        DuplicateTokenEx(token.0, 0x02000000, null_mut(), 2, 1, &mut primary)
                    } != 0
                    {
                        return Ok(OwnedHandle(primary));
                    }
                }
            }
        }
        Err("Windows denied access to a LocalSystem primary token".into())
    }

    const READY_ENV: &str = "WINMNG_SYSTEM_READY_EVENT";
    // TOKEN_INFORMATION_CLASS::TokenSessionId (winnt.h). Changing it requires
    // SeTcbPrivilege, which a LocalSystem token has.
    const TOKEN_SESSION_ID: u32 = 12;
    // TOKEN_ALL_ACCESS: CreateProcessAsUserW needs QUERY, DUPLICATE and
    // ASSIGN_PRIMARY; the session fallback also changes TokenSessionId.
    const TOKEN_ALL_ACCESS: u32 = 0x000F01FF;
    const CONSOLE_ENV: &str = "WINMNG_SYSTEM_PARENT_CONSOLE";
    const STDIO_ENV: &str = "WINMNG_SYSTEM_PARENT_STDIO";
    const STANDARD_STREAMS: [u32; 3] = [(-10i32) as u32, (-11i32) as u32, (-12i32) as u32];
    static READY_EVENT: OnceLock<Mutex<Option<String>>> = OnceLock::new();

    fn redirected_standard_handles() -> String {
        STANDARD_STREAMS
            .map(|kind| {
                let handle = unsafe { GetStdHandle(kind) };
                let mut mode = 0;
                if handle.is_null()
                    || handle as isize == -1
                    || unsafe { GetConsoleMode(handle, &mut mode) } != 0
                {
                    0
                } else {
                    handle as usize
                }
            })
            .map(|handle| handle.to_string())
            .join(",")
    }

    fn restore_redirected_stdio(parent_pid: u32, value: &str) -> Result<(), String> {
        let handles = super::redirected_stdio_handles(value)
            .ok_or("Invalid LocalSystem redirected standard handles")?;
        if handles.iter().all(|handle| *handle == 0) {
            return Ok(());
        }
        let parent = unsafe { OpenProcess(0x0040, 0, parent_pid) };
        if parent.is_null() {
            return Err(last_error("OpenProcess launcher for redirected stdio"));
        }
        let parent = OwnedHandle(parent);
        for (kind, source) in STANDARD_STREAMS.into_iter().zip(handles) {
            if source == 0 {
                continue;
            }
            let mut target = null_mut();
            if unsafe {
                DuplicateHandle(
                    parent.0,
                    source as Handle,
                    GetCurrentProcess(),
                    &mut target,
                    0,
                    0,
                    2,
                )
            } == 0
            {
                return Err(last_error("DuplicateHandle launcher redirected stdio"));
            }
            let target = OwnedHandle(target);
            if unsafe { SetStdHandle(kind, target.0) } == 0 {
                return Err(last_error("SetStdHandle redirected stdio"));
            }
            // Standard handles belong to the process after SetStdHandle. Keep
            // them live until process exit, just like inherited stdio handles.
            std::mem::forget(target);
        }
        Ok(())
    }

    fn child_environment(event: &str) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        let mut entries = std::env::vars_os()
            .filter(|(name, _)| {
                !name.to_string_lossy().eq_ignore_ascii_case(READY_ENV)
                    && !name.to_string_lossy().eq_ignore_ascii_case(CONSOLE_ENV)
                    && !name.to_string_lossy().eq_ignore_ascii_case(STDIO_ENV)
            })
            .collect::<Vec<_>>();
        entries.push((READY_ENV.into(), event.into()));
        entries.push((CONSOLE_ENV.into(), std::process::id().to_string().into()));
        entries.push((STDIO_ENV.into(), redirected_standard_handles().into()));
        entries.sort_by_key(|(name, _)| name.to_string_lossy().to_uppercase());
        let mut environment = Vec::new();
        for (name, value) in entries {
            environment.extend(name.encode_wide());
            environment.push(b'=' as u16);
            environment.extend(value.encode_wide());
            environment.push(0);
        }
        environment.push(0);
        environment
    }

    pub fn prepare_process_environment() {
        let parent = std::env::var(CONSOLE_ENV)
            .ok()
            .and_then(|value| value.parse::<u32>().ok());
        if let Some(pid) = parent {
            unsafe {
                AttachConsole(pid);
            }
        }
        // CreateProcessWithTokenW does not inherit pipe/file standard handles.
        // The launcher stays alive while we run, so duplicate its redirected
        // streams before Rust initializes stdio or starts the Tokio runtime.
        let stdio_error = if let (Some(pid), Ok(value)) = (parent, std::env::var(STDIO_ENV)) {
            restore_redirected_stdio(pid, &value).err()
        } else {
            None
        };
        // This runs at the top of main, before Tokio or other worker threads
        // exist, so the Rust 2024 environment mutation is safe here.
        let ready = std::env::var(READY_ENV).ok();
        unsafe {
            std::env::remove_var(READY_ENV);
            std::env::remove_var(CONSOLE_ENV);
            std::env::remove_var(STDIO_ENV);
        }
        READY_EVENT.get_or_init(|| Mutex::new(ready));
        if let Some(error) = stdio_error {
            eprintln!("LocalSystem could not restore redirected stdin/stdout/stderr: {error}");
        }
    }

    pub fn automatic_system(root: &std::path::Path) -> Result<bool, String> {
        let identity = service_identity();
        if identity.running_as_system || !identity.is_admin {
            return Ok(false);
        }
        let token = match system_token() {
            Ok(token) => token,
            Err(error) => {
                crate::logging::error(format!(
                    "LocalSystem handoff unavailable; continuing as current administrator: {error}"
                ));
                return Ok(false);
            }
        };
        let event_name = format!(
            "Local\\WinMNG-system-ready-{}-{}",
            std::process::id(),
            crate::random_id()
        );
        let event = unsafe { CreateEventW(null_mut(), 1, 0, wide(&event_name).as_ptr()) };
        if event.is_null() {
            return Err(last_error("CreateEventW LocalSystem readiness"));
        }
        let event = OwnedHandle(event);
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
        let command = format!(
            "{} {}",
            super::quote_argument(&exe.to_string_lossy()),
            super::system_arguments(std::env::args().skip(1), &root.to_string_lossy())
        );
        let mut command = wide(&command);
        let mut environment = child_environment(&event_name);
        let mut desktop = wide("winsta0\\default");
        let mut startup: StartupInfo = unsafe { zeroed() };
        startup.cb = size_of::<StartupInfo>() as u32;
        startup.desktop = desktop.as_mut_ptr();
        let mut process: ProcessInfo = unsafe { zeroed() };
        // WithToken requires SeImpersonatePrivilege, normally available to an
        // elevated administrator. It keeps the caller's interactive session.
        unsafe {
            enable_privilege("SeImpersonatePrivilege");
        }
        let launched = unsafe {
            CreateProcessWithTokenW(
                token.0,
                0,
                wide(&exe.to_string_lossy()).as_ptr(),
                command.as_mut_ptr(),
                // Assign the replacement to our kill-on-close job before it
                // can create descendants or open the listener.
                0x400 | 0x0000_0004,
                environment.as_mut_ptr().cast(),
                wide(&cwd.to_string_lossy()).as_ptr(),
                &startup,
                &mut process,
            )
        };
        if launched == 0 {
            crate::logging::error(format!(
                "LocalSystem handoff unavailable; continuing as current administrator: {}",
                last_error("CreateProcessWithTokenW")
            ));
            return Ok(false);
        }
        let child = OwnedHandle(process.process);
        let _thread = OwnedHandle(process.thread);
        let job = match crate::common::windows_job::Job::assign(child.0) {
            Ok(job) => job,
            Err(error) => {
                // Closing a process handle alone never stops its process. Do
                // not leave a suspended replacement after a job-policy error.
                if unsafe { TerminateProcess(child.0, 1) } == 0 {
                    return Err(last_error(
                        "TerminateProcess unowned LocalSystem replacement",
                    ));
                }
                if unsafe { WaitForSingleObject(child.0, 5_000) } != 0 {
                    return Err(last_error(
                        "WaitForSingleObject unowned LocalSystem replacement",
                    ));
                }
                crate::logging::error(format!(
                    "LocalSystem handoff unavailable; continuing as current administrator: cannot own replacement process: {error}"
                ));
                return Ok(false);
            }
        };
        if unsafe { ResumeThread(process.thread) } == u32::MAX {
            let error = last_error("ResumeThread LocalSystem replacement");
            job.terminate();
            return Err(error);
        }
        let handles = [event.0, child.0];
        let ready = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, 30_000) };
        if ready != 0 {
            // Only the process represented by our handle is ever terminated.
            // Do not leave a duplicate server when the startup deadline expires.
            if ready != 1 {
                if unsafe { TerminateProcess(child.0, 1) } == 0 {
                    return Err(last_error(
                        "TerminateProcess stalled LocalSystem replacement",
                    ));
                }
                let stopped = unsafe { WaitForSingleObject(child.0, 5_000) } == 0;
                if !stopped {
                    return Err(last_error(
                        "WaitForSingleObject stopped LocalSystem replacement",
                    ));
                }
            } else if ready == 1 {
                let mut code = 0;
                unsafe {
                    GetExitCodeProcess(child.0, &mut code);
                }
                crate::logging::error(format!(
                    "LocalSystem replacement exited before readiness (status {code}); continuing as current administrator"
                ));
                return Ok(false);
            } else {
                return Err(last_error("WaitForMultipleObjects LocalSystem readiness"));
            }
            crate::logging::error(format!(
                "LocalSystem replacement did not become ready within 30 seconds; continuing as current administrator. See {}",
                root.join("winmng.log").display()
            ));
            return Ok(false);
        }
        println!(
            "WinMNG is running as LocalSystem (PID {}); original data directory: {}",
            process.pid,
            root.display()
        );
        // Keep the launching command attached to the owned server's lifetime.
        // Both processes share the console, including Ctrl+C; no service or
        // scheduled task is installed by a normal executable launch.
        if unsafe { WaitForSingleObject(child.0, u32::MAX) } != 0 {
            return Err(last_error("WaitForSingleObject LocalSystem replacement"));
        }
        let mut code = 0;
        if unsafe { GetExitCodeProcess(child.0, &mut code) } == 0 {
            return Err(last_error("GetExitCodeProcess LocalSystem replacement"));
        }
        if code != 0 {
            return Err(format!(
                "LocalSystem replacement exited with status {code}; see {}",
                root.join("winmng.log").display()
            ));
        }
        Ok(true)
    }

    pub fn notify_ready() -> Result<(), String> {
        let Some(name) = READY_EVENT
            .get_or_init(|| Mutex::new(None))
            .lock()
            .map_err(|_| "Readiness-event state lock poisoned")?
            .take()
        else {
            return Ok(());
        };
        if !name.starts_with("Local\\WinMNG-system-ready-")
            || name.len() > 256
            || !service_identity().running_as_system
        {
            return Err("Invalid LocalSystem readiness handoff".into());
        }
        let event = unsafe { OpenEventW(2, 0, wide(&name).as_ptr()) };
        if event.is_null() {
            return Err(last_error("OpenEventW LocalSystem readiness"));
        }
        let event = OwnedHandle(event);
        if unsafe { SetEvent(event.0) } == 0 {
            return Err(last_error("SetEvent LocalSystem readiness"));
        }
        Ok(())
    }

    /// Report the effective Windows identity. LocalSystem is an account used
    /// by the service control manager and is not assumed for ordinary runs.
    pub fn service_identity() -> super::ServiceIdentity {
        let mut buffer = vec![0u16; 32768];
        let mut size = buffer.len() as u32;
        let account = unsafe { GetUserNameW(buffer.as_mut_ptr(), &mut size) };
        let account = if account != 0 && size > 0 {
            String::from_utf16_lossy(&buffer[..(size as usize).saturating_sub(1)])
        } else {
            "unknown".into()
        };
        let mut token = null_mut();
        let running_as_system =
            if unsafe { OpenProcessToken(GetCurrentProcess(), 8, &mut token) } != 0 {
                let token = OwnedHandle(token);
                is_system_token(token.0)
            } else {
                false
            };
        let is_admin = unsafe { IsUserAnAdmin() } != 0;
        super::ServiceIdentity {
            account,
            is_admin,
            running_as_system,
            // LocalSystem is a built-in service account on supported Windows
            // versions. Creating services still requires an administrator;
            // the installer performs an actual create attempt and handles
            // policy/SCM restrictions rather than treating this hint as proof.
            local_system_available: true,
            recommended_account: if is_admin {
                "LocalSystem (fallback: current administrator)".into()
            } else {
                "current-user".into()
            },
        }
    }
    #[cfg(winmng_feature = "monitor")]
    static STOPPING: AtomicBool = AtomicBool::new(false);
    #[cfg(winmng_feature = "monitor")]
    struct OwnedAgent {
        process: usize,
        token: String,
    }
    #[cfg(winmng_feature = "monitor")]
    fn processes() -> &'static Mutex<HashMap<u32, OwnedAgent>> {
        static P: OnceLock<Mutex<HashMap<u32, OwnedAgent>>> = OnceLock::new();
        P.get_or_init(|| Mutex::new(HashMap::new()))
    }
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }
    #[cfg(winmng_feature = "monitor")]
    unsafe fn read_wide(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut n = 0;
        while n < 32768 && unsafe { *p.add(n) } != 0 {
            n += 1
        }
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) })
    }
    fn last_error(context: &str) -> String {
        format!("{context}: {}", std::io::Error::last_os_error())
    }
    #[cfg(winmng_feature = "monitor")]
    pub fn own_session_id() -> u32 {
        unsafe {
            let mut sid = 0;
            ProcessIdToSessionId(GetCurrentProcessId(), &mut sid);
            sid
        }
    }
    #[cfg(winmng_feature = "monitor")]
    pub fn current_process_is_system() -> bool {
        unsafe {
            let mut token = null_mut();
            if OpenProcessToken(GetCurrentProcess(), 8, &mut token) == 0 {
                return false;
            }
            let is_system = is_system_token(token);
            CloseHandle(token);
            is_system
        }
    }
    #[cfg(winmng_feature = "monitor")]
    pub fn sessions() -> Vec<Value> {
        unsafe {
            let mut info = null_mut();
            let mut count = 0;
            if WTSEnumerateSessionsW(null_mut(), 0, 1, &mut info, &mut count) == 0 {
                return Vec::new();
            }
            if info.is_null() || count == 0 {
                if !info.is_null() {
                    WTSFreeMemory(info.cast());
                }
                return Vec::new();
            }
            let mut out = Vec::new();
            for s in std::slice::from_raw_parts(info, count as usize) {
                if s.id == 0 {
                    continue;
                }
                let mut user_ptr = null_mut();
                let mut bytes = 0;
                let user =
                    if WTSQuerySessionInformationW(null_mut(), s.id, 5, &mut user_ptr, &mut bytes)
                        != 0
                        && !user_ptr.is_null()
                    {
                        let u = read_wide(user_ptr);
                        WTSFreeMemory(user_ptr.cast());
                        u
                    } else {
                        String::new()
                    };
                let station = read_wide(s.station);
                let name = [
                    "Active",
                    "Connected",
                    "ConnectQuery",
                    "Shadow",
                    "Disconnected",
                    "Idle",
                    "Listen",
                    "Reset",
                    "Down",
                    "Init",
                ]
                .get(s.state as usize)
                .copied()
                .unwrap_or("Unknown");
                out.push(json!({"session_id":s.id,"monitor":1,"user":user,"station":station,"state":s.state,"state_name":name,"type":"session","label":format!("[Session {}] {} ({name})",s.id,user)}));
            }
            WTSFreeMemory(info.cast());
            out.sort_by_key(|s| s["session_id"].as_u64().unwrap_or(0));
            out
        }
    }
    unsafe fn enable_privilege(name: &str) {
        let mut token = null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), 0x20 | 8, &mut token) } == 0 {
            return;
        }
        let mut privileges: Privileges = unsafe { zeroed() };
        privileges.count = 1;
        privileges.attributes = 2;
        if unsafe { LookupPrivilegeValueW(null(), wide(name).as_ptr(), &mut privileges.luid) } != 0
        {
            unsafe {
                AdjustTokenPrivileges(token, 0, &privileges, 0, null_mut(), null_mut());
            }
        }
        unsafe {
            CloseHandle(token);
        }
    }
    #[cfg(winmng_feature = "monitor")]
    fn enable_privilege_checked(name: &str) -> Result<(), String> {
        let mut token = null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), 0x20 | 8, &mut token) } == 0 {
            return Err(last_error("OpenProcessToken for privilege"));
        }
        let token = OwnedHandle(token);
        let mut privilege: Privileges = unsafe { zeroed() };
        privilege.count = 1;
        privilege.attributes = 2;
        if unsafe { LookupPrivilegeValueW(null(), wide(name).as_ptr(), &mut privilege.luid) } == 0 {
            return Err(last_error(&format!("LookupPrivilegeValueW({name})")));
        }
        unsafe {
            SetLastError(0);
        }
        if unsafe { AdjustTokenPrivileges(token.0, 0, &privilege, 0, null_mut(), null_mut()) } == 0
        {
            return Err(last_error(&format!("AdjustTokenPrivileges({name})")));
        }
        let status = unsafe { GetLastError() };
        if status != 0 {
            return Err(format!(
                "AdjustTokenPrivileges({name}): {}",
                std::io::Error::from_raw_os_error(status as i32)
            ));
        }
        Ok(())
    }
    #[cfg(winmng_feature = "monitor")]
    fn agent_primary_token(sid: u32) -> Result<OwnedHandle, String> {
        // Prefer a real token from the target logon. If CreateProcessAsUser
        // rejects it (some Windows session/desktop ACL configurations do),
        // ensure_agent retries with a SYSTEM token assigned to this session.
        let mut user = null_mut();
        if unsafe { WTSQueryUserToken(sid, &mut user) } != 0 {
            let mut primary = null_mut();
            let ok =
                unsafe { DuplicateTokenEx(user, TOKEN_ALL_ACCESS, null_mut(), 2, 1, &mut primary) };
            unsafe {
                CloseHandle(user);
            }
            return if ok == 0 {
                Err(last_error("DuplicateTokenEx"))
            } else {
                Ok(OwnedHandle(primary))
            };
        }
        let wts_error = last_error("WTSQueryUserToken");
        // Mirror dwservice/agent's startProcessInActiveConsole: a SYSTEM
        // service can move its own primary token into the requested session
        // when a session token is absent (for example after reconnect).
        let mut own = null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), 8 | 2, &mut own) } == 0 {
            return Err(format!(
                "{wts_error}; opening the current token also failed: {}",
                last_error("OpenProcessToken")
            ));
        }
        let own = OwnedHandle(own);
        if !is_system_token(own.0) {
            return Err(format!(
                "{wts_error}; WinMNG must run as LocalSystem/service to control session {sid}"
            ));
        }
        enable_privilege_checked("SeTcbPrivilege")?;
        let mut primary = null_mut();
        if unsafe { DuplicateTokenEx(own.0, TOKEN_ALL_ACCESS, null_mut(), 2, 1, &mut primary) } == 0
        {
            return Err(last_error("DuplicateTokenEx for LocalSystem session agent"));
        }
        let primary = OwnedHandle(primary);
        let session = sid;
        let changed = unsafe {
            SetTokenInformation(
                primary.0,
                TOKEN_SESSION_ID,
                (&raw const session).cast(),
                size_of::<u32>() as u32,
            )
        };
        if changed == 0 {
            return Err(format!(
                "SetTokenInformation(TokenSessionId) for session {sid}: {}",
                last_error("SetTokenInformation")
            ));
        }
        Ok(primary)
    }

    #[cfg(winmng_feature = "monitor")]
    fn system_primary_token_for_session(sid: u32) -> Result<OwnedHandle, String> {
        let mut own = null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), 8 | 2, &mut own) } == 0 {
            return Err(last_error("OpenProcessToken for SYSTEM session fallback"));
        }
        let own = OwnedHandle(own);
        if !is_system_token(own.0) {
            return Err(
                "WinMNG must run as LocalSystem/service to use the SYSTEM session fallback".into(),
            );
        }
        enable_privilege_checked("SeTcbPrivilege")?;
        let mut primary = null_mut();
        if unsafe { DuplicateTokenEx(own.0, TOKEN_ALL_ACCESS, null_mut(), 2, 1, &mut primary) } == 0
        {
            return Err(last_error("DuplicateTokenEx for SYSTEM session fallback"));
        }
        let primary = OwnedHandle(primary);
        let session = sid;
        if unsafe {
            SetTokenInformation(
                primary.0,
                TOKEN_SESSION_ID,
                (&raw const session).cast(),
                size_of::<u32>() as u32,
            )
        } == 0
        {
            return Err(last_error("SetTokenInformation(TokenSessionId)"));
        }
        Ok(primary)
    }

    #[cfg(winmng_feature = "monitor")]
    pub fn session_launch_diagnostics(sid: u32) -> Vec<String> {
        fn probe(
            label: &str,
            token: &OwnedHandle,
            app: &std::path::Path,
            args: &str,
            environment: bool,
        ) -> String {
            unsafe {
                let mut session = u32::MAX;
                let mut returned = 0;
                let session_result = GetTokenInformation(
                    token.0,
                    TOKEN_SESSION_ID,
                    (&raw mut session).cast(),
                    size_of::<u32>() as u32,
                    &mut returned,
                );
                let session_info = if session_result == 0 {
                    last_error("GetTokenInformation(TokenSessionId)")
                } else {
                    session.to_string()
                };
                let mut env = null_mut();
                if environment && CreateEnvironmentBlock(&mut env, token.0, 0) == 0 {
                    return format!(
                        "Launch diagnostic {label}: CreateEnvironmentBlock failed: {}",
                        last_error("CreateEnvironmentBlock")
                    );
                }
                let mut cmd = wide(args);
                let mut startup: StartupInfo = zeroed();
                startup.cb = size_of::<StartupInfo>() as u32;
                let mut process: ProcessInfo = zeroed();
                let app_wide = wide(&app.to_string_lossy());
                let ok = CreateProcessAsUserW(
                    token.0,
                    app_wide.as_ptr(),
                    cmd.as_mut_ptr(),
                    null_mut(),
                    null_mut(),
                    0,
                    if environment { 0x08000000 | 0x400 } else { 0 },
                    env,
                    null(),
                    &startup,
                    &mut process,
                );
                let create_error = (ok == 0).then(|| last_error("CreateProcessAsUserW diagnostic"));
                if !env.is_null() {
                    DestroyEnvironmentBlock(env);
                }
                if ok == 0 {
                    return format!(
                        "Launch diagnostic {label}: token_session={session_info}, image={}, CreateProcessAsUserW failed: {}",
                        app.display(),
                        create_error.unwrap_or_else(|| "unknown error".into())
                    );
                }
                let _process = OwnedHandle(process.process);
                let _thread = OwnedHandle(process.thread);
                let _ = TerminateProcess(process.process, 0);
                let _ = WaitForSingleObject(process.process, 2_000);
                format!(
                    "Launch diagnostic {label}: token_session={session_info}, image={}, CreateProcessAsUserW succeeded (pid={})",
                    app.display(),
                    process.pid
                )
            }
        }
        fn probe_with_token(token: &OwnedHandle, app: &std::path::Path) -> String {
            unsafe {
                let app_arg = format!("\"{}\"", app.display());
                let app_wide = wide(&app_arg);
                let mut cmd = app_wide.clone();
                let mut startup: StartupInfo = zeroed();
                startup.cb = size_of::<StartupInfo>() as u32;
                let mut process: ProcessInfo = zeroed();
                let ok = CreateProcessWithTokenW(
                    token.0,
                    0,
                    app_wide.as_ptr(),
                    cmd.as_mut_ptr(),
                    0,
                    null_mut(),
                    null(),
                    &startup,
                    &mut process,
                );
                if ok == 0 {
                    return format!(
                        "Launch diagnostic CreateProcessWithTokenW: {}",
                        last_error("CreateProcessWithTokenW")
                    );
                }
                let _process = OwnedHandle(process.process);
                let _thread = OwnedHandle(process.thread);
                let mut actual_session = u32::MAX;
                let session_result = ProcessIdToSessionId(process.pid, &mut actual_session);
                let _ = TerminateProcess(process.process, 0);
                let _ = WaitForSingleObject(process.process, 2_000);
                format!(
                    "Launch diagnostic CreateProcessWithTokenW succeeded (pid={}, process_session={})",
                    process.pid,
                    if session_result == 0 {
                        last_error("ProcessIdToSessionId")
                    } else {
                        actual_session.to_string()
                    }
                )
            }
        }

        let mut results = Vec::new();
        for privilege in [
            "SeAssignPrimaryTokenPrivilege",
            "SeIncreaseQuotaPrivilege",
            "SeTcbPrivilege",
            "SeImpersonatePrivilege",
        ] {
            if let Err(error) = enable_privilege_checked(privilege) {
                results.push(format!(
                    "Launch diagnostic privilege {privilege} unavailable: {error}"
                ));
            }
        }
        let user = unsafe {
            let mut token = null_mut();
            if WTSQueryUserToken(sid, &mut token) == 0 {
                results.push(format!(
                    "Launch diagnostic user token unavailable: {}",
                    last_error("WTSQueryUserToken")
                ));
                None
            } else {
                let mut primary = null_mut();
                let duplicated =
                    DuplicateTokenEx(token, TOKEN_ALL_ACCESS, null_mut(), 2, 1, &mut primary);
                CloseHandle(token);
                if duplicated == 0 {
                    results.push(format!(
                        "Launch diagnostic user token duplication failed: {}",
                        last_error("DuplicateTokenEx")
                    ));
                    None
                } else {
                    Some(OwnedHandle(primary))
                }
            }
        };
        let (system, system_error) = match system_primary_token_for_session(sid) {
            Ok(token) => (Some(token), None),
            Err(error) => (None, Some(error)),
        };
        let system_exe = std::path::Path::new(r"C:\Windows\System32\whoami.exe");
        let manager_exe = match std::env::current_exe() {
            Ok(path) => path,
            Err(error) => {
                results.push(format!("Launch diagnostic current_exe failed: {error}"));
                return results;
            }
        };
        for (label, token) in [("user", user.as_ref()), ("SYSTEM", system.as_ref())] {
            let Some(token) = token else {
                if label == "SYSTEM" {
                    results.push(format!(
                        "Launch diagnostic SYSTEM token unavailable: {}",
                        system_error.as_deref().unwrap_or("unknown error")
                    ));
                }
                continue;
            };
            results.push(probe(
                &format!("{label} / Windows whoami"),
                token,
                system_exe,
                r#""C:\Windows\System32\whoami.exe""#,
                true,
            ));
            results.push(probe(
                &format!("{label} / Windows whoami without environment"),
                token,
                system_exe,
                r#""C:\Windows\System32\whoami.exe""#,
                false,
            ));
            results.push(probe(
                &format!("{label} / WinMNG image"),
                token,
                &manager_exe,
                &format!(
                    "\"{}\" --agent-session {sid} --agent-token {} --agent-port 51099",
                    manager_exe.display(),
                    "0".repeat(32)
                ),
                true,
            ));
        }
        if let Some(token) = user.as_ref() {
            results.push(probe_with_token(token, system_exe));
        }
        unsafe {
            let mut own = null_mut();
            if OpenProcessToken(GetCurrentProcess(), 8 | 2, &mut own) == 0 {
                results.push(format!(
                    "Launch diagnostic current token open failed: {}",
                    last_error("OpenProcessToken")
                ));
            } else {
                let own = OwnedHandle(own);
                let mut primary = null_mut();
                if DuplicateTokenEx(own.0, TOKEN_ALL_ACCESS, null_mut(), 2, 1, &mut primary) == 0 {
                    results.push(format!(
                        "Launch diagnostic current token duplication failed: {}",
                        last_error("DuplicateTokenEx")
                    ));
                } else {
                    results.push(probe(
                        "SYSTEM / whoami in caller session",
                        &OwnedHandle(primary),
                        system_exe,
                        r#""C:\Windows\System32\whoami.exe""#,
                        false,
                    ));
                }
            }
        }
        results
    }

    #[cfg(winmng_feature = "monitor")]
    pub fn ensure_agent(sid: u32, token: &str, port: u16) -> Result<(), String> {
        if sid == 0
            || sid > 47535
            || port == 0
            || token.len() < 32
            || token.len() > 256
            || !token.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Err("Invalid session, agent token or port".into());
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut owned = processes()
            .lock()
            .map_err(|_| "Agent process lock poisoned")?;
        if STOPPING.load(Ordering::Acquire) {
            return Err("Session agent manager is stopping".into());
        }
        unsafe {
            if let Some(agent) = owned.get(&sid) {
                let handle = agent.process as Handle;
                let mut code = 0;
                if GetExitCodeProcess(handle, &mut code) != 0 && code == 259 {
                    if agent.token == token {
                        // The async caller authenticates /health before routing
                        // any input or capture request to this live process.
                        return Ok(());
                    }
                    // A server token change must not silently reuse an agent
                    // whose router accepts the previous token. Only terminate
                    // the process represented by our owned handle.
                    if TerminateProcess(handle, 0) == 0 {
                        return Err(last_error("TerminateProcess stale session agent"));
                    }
                    if WaitForSingleObject(handle, 2000) != 0 {
                        return Err("The previous session agent did not exit in time".into());
                    }
                }
                CloseHandle(handle);
                owned.remove(&sid);
            }
            if !sessions().iter().any(|s| {
                s["session_id"].as_u64() == Some(sid as u64) && super::session_controllable(s)
            }) {
                return Err("The target session has no logged-in user or is unavailable".into());
            }
            for p in [
                "SeAssignPrimaryTokenPrivilege",
                "SeIncreaseQuotaPrivilege",
                "SeTcbPrivilege",
            ] {
                enable_privilege_checked(p)?;
            }
            let command = format!(
                "\"{}\" --agent-session {sid} --agent-token {token} --agent-port {port}",
                exe.display()
            );
            let mut desktop = wide("winsta0\\default");
            let mut si: StartupInfo = zeroed();
            si.cb = size_of::<StartupInfo>() as u32;
            si.desktop = desktop.as_mut_ptr();
            // Some service/session combinations deny access to WinSta0\Default
            // even when CreateProcessAsUser has a valid primary token. Let the
            // process inherit the session desktop in that case.
            let mut inherited_si: StartupInfo = zeroed();
            inherited_si.cb = size_of::<StartupInfo>() as u32;
            let launch = |primary: &OwnedHandle| -> Result<ProcessInfo, String> {
                let mut env = null_mut();
                if CreateEnvironmentBlock(&mut env, primary.0, 0) == 0 {
                    return Err(last_error("CreateEnvironmentBlock"));
                }
                let mut cmd = wide(&command);
                let mut process: ProcessInfo = zeroed();
                let app = wide(&exe.to_string_lossy());
                let mut create = |startup: &StartupInfo, process: &mut ProcessInfo| {
                    CreateProcessAsUserW(
                        primary.0,
                        app.as_ptr(),
                        cmd.as_mut_ptr(),
                        null_mut(),
                        null_mut(),
                        0,
                        0x08000000 | 0x400,
                        env,
                        null(),
                        startup,
                        process,
                    )
                };
                let ok = create(&si, &mut process);
                let desktop_error =
                    (ok == 0).then(|| last_error("CreateProcessAsUserW with WinSta0\\Default"));
                let ok = if desktop_error.is_some() {
                    process = zeroed();
                    create(&inherited_si, &mut process)
                } else {
                    ok
                };
                // Do not try CreateProcessWithTokenW here: Windows explicitly
                // runs that API in the caller's session, not the token's
                // session. This agent must be started in the requested session.
                let error = (ok == 0).then(|| {
                    format!(
                        "{}; inherited desktop retry: {}",
                        desktop_error.unwrap_or_default(),
                        last_error("CreateProcessAsUserW")
                    )
                });
                DestroyEnvironmentBlock(env);
                error.map_or(Ok(process), Err)
            };
            let primary = agent_primary_token(sid)?;
            let process = match launch(&primary) {
                Ok(process) => process,
                Err(user_error) => match system_primary_token_for_session(sid) {
                    Ok(system) => launch(&system).map_err(|system_error| {
                        format!(
                            "Could not start session {sid} agent with either token; user token: {user_error}; SYSTEM token: {system_error}"
                        )
                    })?,
                    Err(system_error) => {
                        return Err(format!(
                            "Could not start session {sid} agent with user token: {user_error}; SYSTEM fallback unavailable: {system_error}"
                        ));
                    }
                },
            };
            let pi = process;
            CloseHandle(pi.thread);
            owned.insert(
                sid,
                OwnedAgent {
                    process: pi.process as usize,
                    token: token.to_owned(),
                },
            );
            Ok(())
        }
    }
    #[cfg(winmng_feature = "monitor")]
    pub fn stop_agents() {
        STOPPING.store(true, Ordering::Release);
        if let Ok(mut owned) = processes().lock() {
            for (_, agent) in owned.drain() {
                unsafe {
                    TerminateProcess(agent.process as Handle, 0);
                    CloseHandle(agent.process as Handle);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn redirected_stdio_accepts_only_three_valid_launcher_handle_values() {
        assert_eq!(redirected_stdio_handles("0,42,84"), Some([0, 42, 84]));
        assert_eq!(redirected_stdio_handles("0,0,0"), Some([0, 0, 0]));
        for malformed in ["", "1,2", "1,2,3,4", "-1,2,3", "stdin,2,3", "1,,3"] {
            assert_eq!(redirected_stdio_handles(malformed), None, "{malformed}");
        }
        assert_eq!(
            redirected_stdio_handles(&format!("0,{},0", usize::MAX)),
            None
        );
        assert_eq!(
            redirected_stdio_handles("0,99999999999999999999999999999999999999,0"),
            None
        );
    }

    #[cfg(winmng_feature = "monitor")]
    #[test]
    fn session_controllable_allows_disconnected_logon_sessions() {
        let session = |state: u32, user: &str| {
            serde_json::json!({
                "state": state, "user": user, "session_id": 7
            })
        };
        for state in [0, 1, 3, 4, 5] {
            assert!(session_controllable(&session(state, "user")));
        }
        for state in [2, 6, 7, 8, 9, 10] {
            assert!(!session_controllable(&session(state, "user")));
        }
        assert!(!session_controllable(&session(0, "")));
    }

    #[test]
    fn quotes_windows_arguments() {
        assert_eq!(quote_argument(""), "\"\"");
        assert_eq!(quote_argument("hello world"), "\"hello world\"");
        assert_eq!(quote_argument("a\"b"), "\"a\\\"b\"");
        assert_eq!(quote_argument("C:\\dir\\"), "\"C:\\dir\\\\\"");
    }

    #[test]
    fn system_handoff_preserves_options_and_replaces_data_root() {
        let args = [
            "--admin",
            "--root",
            "relative data",
            "--port",
            "9876",
            "--server",
            "https://relay.example/path?q=a&b=c",
        ];
        let command = system_arguments(args.into_iter().map(str::to_owned), "C:\\Người dùng\\data");
        assert_eq!(
            command,
            "\"--port\" \"9876\" \"--server\" \"https://relay.example/path?q=a&b=c\" \"--root\" \"C:\\Người dùng\\data\""
        );
    }

    #[test]
    fn system_handoff_adds_original_users_root_when_cli_omits_it() {
        assert_eq!(
            system_arguments(["--outbound-only".into()], "C:\\Users\\Original\\.winmng"),
            "\"--outbound-only\" \"--root\" \"C:\\Users\\Original\\.winmng\""
        );
    }
}
