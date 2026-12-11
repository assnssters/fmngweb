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
#[cfg(winmng_feature = "monitor")]
pub fn ensure_agent(session_id: u32, token: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        native::ensure_agent(session_id, token)
    }
    #[cfg(not(windows))]
    {
        let _ = (session_id, token);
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

/// Relaunch with the user's UAC consent if this process is not elevated.
pub fn elevate() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    {
        native::elevate().map_err(Into::into)
    }
    #[cfg(not(windows))]
    {
        Err("--admin requires Windows; on Unix start the program with the desired account".into())
    }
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

#[cfg(windows)]
mod native {
    #[cfg(winmng_feature = "monitor")]
    use serde_json::{Value, json};
    #[cfg(winmng_feature = "monitor")]
    use std::{
        collections::HashMap,
        mem::{size_of, zeroed},
        ptr::null,
        sync::{
            Mutex, OnceLock,
            atomic::{AtomicBool, Ordering},
        },
    };
    use std::{ffi::c_void, ptr::null_mut};
    type Handle = *mut c_void;
    #[cfg(winmng_feature = "monitor")]
    #[repr(C)]
    struct WtsSession {
        id: u32,
        station: *mut u16,
        state: u32,
    }
    #[cfg(winmng_feature = "monitor")]
    #[repr(C)]
    struct Luid {
        low: u32,
        high: i32,
    }
    #[cfg(winmng_feature = "monitor")]
    #[repr(C)]
    struct Privileges {
        count: u32,
        luid: Luid,
        attributes: u32,
    }
    #[cfg(winmng_feature = "monitor")]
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
    #[cfg(winmng_feature = "monitor")]
    #[repr(C)]
    struct ProcessInfo {
        process: Handle,
        thread: Handle,
        pid: u32,
        tid: u32,
    }
    #[cfg(winmng_feature = "monitor")]
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> Handle;
        fn GetCurrentProcessId() -> u32;
        fn ProcessIdToSessionId(pid: u32, sid: *mut u32) -> i32;
        fn CloseHandle(h: Handle) -> i32;
        fn GetExitCodeProcess(h: Handle, code: *mut u32) -> i32;
        fn TerminateProcess(h: Handle, code: u32) -> i32;
        fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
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
    #[cfg(winmng_feature = "monitor")]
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
    pub fn elevate() -> Result<(), String> {
        if unsafe { IsUserAnAdmin() } != 0 {
            return Ok(());
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let args = std::env::args()
            .skip(1)
            .filter(|s| s != "--admin")
            .map(|s| super::quote_argument(&s))
            .collect::<Vec<_>>()
            .join(" ");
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
        let running_as_system = account.eq_ignore_ascii_case("SYSTEM");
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
    #[cfg(winmng_feature = "monitor")]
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
    #[cfg(winmng_feature = "monitor")]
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
    pub fn ensure_agent(sid: u32, token: &str) -> Result<(), String> {
        if sid == 0
            || sid > 47535
            || token.len() < 32
            || token.len() > 256
            || !token.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Err("Invalid session or agent token".into());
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
                s["session_id"].as_u64() == Some(sid as u64)
                    && s["user"].as_str().is_some_and(|s| !s.is_empty())
                    && matches!(s["state"].as_u64(), Some(0 | 1))
            }) {
                return Err("The target session has no active logged-in user".into());
            }
            for p in [
                "SeTcbPrivilege",
                "SeAssignPrimaryTokenPrivilege",
                "SeIncreaseQuotaPrivilege",
                "SeDebugPrivilege",
            ] {
                enable_privilege(p)
            }
            let mut user = null_mut();
            if WTSQueryUserToken(sid, &mut user) == 0 {
                return Err(last_error(
                    "WTSQueryUserToken (requires SYSTEM/session-token privileges)",
                ));
            }
            let mut primary = null_mut();
            let ok = DuplicateTokenEx(user, 0x02000000, null_mut(), 2, 1, &mut primary);
            CloseHandle(user);
            if ok == 0 {
                return Err(last_error("DuplicateTokenEx"));
            }
            let mut env = null_mut();
            if CreateEnvironmentBlock(&mut env, primary, 0) == 0 {
                CloseHandle(primary);
                return Err(last_error("CreateEnvironmentBlock"));
            }
            let mut cmd = wide(&format!(
                "\"{}\" --agent-session {sid} --agent-token {token}",
                exe.display()
            ));
            let mut desktop = wide("winsta0\\default");
            let mut si: StartupInfo = zeroed();
            si.cb = size_of::<StartupInfo>() as u32;
            si.desktop = desktop.as_mut_ptr();
            let mut pi: ProcessInfo = zeroed();
            let ok = CreateProcessAsUserW(
                primary,
                wide(&exe.to_string_lossy()).as_ptr(),
                cmd.as_mut_ptr(),
                null_mut(),
                null_mut(),
                0,
                0x08000000 | 0x400,
                env,
                null(),
                &si,
                &mut pi,
            );
            let err = if ok == 0 {
                Some(last_error("CreateProcessAsUserW"))
            } else {
                None
            };
            DestroyEnvironmentBlock(env);
            CloseHandle(primary);
            if let Some(e) = err {
                return Err(e);
            }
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
    fn quotes_windows_arguments() {
        assert_eq!(quote_argument(""), "\"\"");
        assert_eq!(quote_argument("hello world"), "\"hello world\"");
        assert_eq!(quote_argument("a\"b"), "\"a\\\"b\"");
        assert_eq!(quote_argument("C:\\dir\\"), "\"C:\\dir\\\\\"");
    }
}
