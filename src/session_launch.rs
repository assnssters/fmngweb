#![cfg(windows)]
//! Start a process in another Windows logon session using CreateProcessAsUserW.
//!
//! CreateProcessWithTokenW is deliberately not used here: on supported Windows
//! versions it can create the process in the caller's session even when the
//! token names another session. Every successful launch is checked against the
//! requested session before its process handle is returned.

use std::{
    ffi::{OsStr, c_void},
    mem::{size_of, zeroed},
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::{null, null_mut},
    time::Duration,
};

use windows_sys::Win32::{
    Foundation::{
        CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE, LUID, SysAllocString,
        SysFreeString,
    },
    Security::{
        AdjustTokenPrivileges, DuplicateTokenEx, GetTokenInformation, ImpersonateLoggedOnUser,
        IsWellKnownSid, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, RevertToSelf,
        SE_PRIVILEGE_ENABLED, SecurityImpersonation, SetTokenInformation, TOKEN_ADJUST_PRIVILEGES,
        TOKEN_ALL_ACCESS, TOKEN_DUPLICATE, TOKEN_PRIVILEGES, TOKEN_QUERY, TokenPrimary,
        TokenSessionId, TokenUser,
    },
    System::{
        Com::{
            CLSCTX_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
            DISPATCH_METHOD, DISPATCH_PROPERTYGET, DISPPARAMS, EXCEPINFO,
        },
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock},
        JobObjects::IsProcessInJob,
        RemoteDesktop::{
            ProcessIdToSessionId, WTS_SESSION_INFOW, WTSEnumerateSessionsW, WTSFreeMemory,
            WTSQueryUserToken,
        },
        Threading::{
            CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_CONSOLE, CREATE_NO_WINDOW, CREATE_SUSPENDED,
            CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, GetCurrentProcess,
            GetCurrentProcessId, GetExitCodeProcess, OpenProcess, PROCESS_INFORMATION,
            PROCESS_QUERY_LIMITED_INFORMATION, ResumeThread, STARTF_USESHOWWINDOW, STARTUPINFOW,
            TerminateProcess, WaitForSingleObject,
        },
        Variant::{VARIANT, VT_BSTR, VT_DISPATCH, VT_EMPTY, VT_I4, VT_NULL, VariantClear},
    },
};
use windows_sys::core::GUID;

const ERROR_NOT_ALL_ASSIGNED: u32 = 1300;
const WIN_LOCAL_SYSTEM_SID: i32 = 22;
const STILL_ACTIVE: u32 = 259;
const MAX_COMMAND_LINE_UNITS: usize = 32_767;

fn null_handle() -> HANDLE {
    null_mut()
}

fn is_null(handle: HANDLE) -> bool {
    handle.is_null()
}

struct OwnedHandle(HANDLE);

impl OwnedHandle {
    fn new(handle: HANDLE) -> Self {
        Self(handle)
    }

    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !is_null(self.0) && self.0 != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(self.0) };
        }
    }
}

struct Environment(*mut c_void);

impl Environment {
    fn new(token: HANDLE) -> Result<Self, u32> {
        let mut block = null_mut();
        if unsafe { CreateEnvironmentBlock(&mut block, token, 0) } == 0 || block.is_null() {
            Err(unsafe { GetLastError() })
        } else {
            Ok(Self(block))
        }
    }

    fn as_ptr(&self) -> *const c_void {
        self.0.cast_const()
    }
}

impl Drop for Environment {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { DestroyEnvironmentBlock(self.0) };
        }
    }
}

fn wide(value: &str) -> Vec<u16> {
    OsStr::new(value)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

unsafe fn wide_ptr_to_string(value: *const u16) -> String {
    if value.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    // WTS and ToolHelp names are null-terminated OS-owned strings. Keep a hard
    // bound in case a malformed pointer is ever returned by the API.
    while len < 32_768 && unsafe { *value.add(len) } != 0 {
        len += 1;
    }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(value, len) })
}

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub id: u32,
    pub state: i32,
    pub name: String,
}

pub fn state_name(state: i32) -> &'static str {
    match state {
        0 => "Active",
        1 => "Connected",
        2 => "ConnectQuery",
        3 => "Shadow",
        4 => "Disconnected",
        5 => "Idle",
        6 => "Listen",
        7 => "Reset",
        8 => "Down",
        9 => "Init",
        _ => "Unknown",
    }
}

pub fn list_sessions() -> Result<Vec<SessionInfo>, String> {
    unsafe {
        let mut sessions: *mut WTS_SESSION_INFOW = null_mut();
        let mut count = 0u32;
        if WTSEnumerateSessionsW(null_handle(), 0, 1, &mut sessions, &mut count) == 0 {
            let error = GetLastError();
            if !sessions.is_null() {
                WTSFreeMemory(sessions.cast());
            }
            return Err(format!("WTSEnumerateSessionsW failed: {error}"));
        }
        if sessions.is_null() && count != 0 {
            return Err("WTSEnumerateSessionsW returned a null session list".into());
        }
        if count == 0 {
            if !sessions.is_null() {
                WTSFreeMemory(sessions.cast());
            }
            return Ok(Vec::new());
        }
        if sessions.is_null() {
            return Err("WTSEnumerateSessionsW returned no memory for its session list".into());
        }
        let mut result = Vec::with_capacity(count as usize);
        for session in std::slice::from_raw_parts(sessions, count as usize) {
            result.push(SessionInfo {
                id: session.SessionId,
                state: session.State,
                name: wide_ptr_to_string(session.pWinStationName),
            });
        }
        if !sessions.is_null() {
            WTSFreeMemory(sessions.cast());
        }
        Ok(result)
    }
}

#[allow(dead_code)]
pub fn find_interactive_session(exclude: Option<u32>) -> Option<u32> {
    list_sessions().ok()?.into_iter().find_map(|session| {
        ((session.state == 0 || session.state == 1)
            && session.id != 0
            && Some(session.id) != exclude)
            .then_some(session.id)
    })
}

fn enable_privileges(names: &[&str]) -> Vec<String> {
    let mut messages = Vec::new();
    unsafe {
        let mut raw_token = null_handle();
        if windows_sys::Win32::System::Threading::OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut raw_token,
        ) == 0
        {
            messages.push(format!(
                "OpenProcessToken for privileges failed: {}",
                GetLastError()
            ));
            return messages;
        }
        let token = OwnedHandle::new(raw_token);
        for name in names {
            let mut luid = LUID {
                LowPart: 0,
                HighPart: 0,
            };
            let name_wide = wide(name);
            if LookupPrivilegeValueW(null(), name_wide.as_ptr(), &mut luid) == 0 {
                messages.push(format!("{name}: lookup failed ({})", GetLastError()));
                continue;
            }
            let privileges = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            // AdjustTokenPrivileges may report success even when the token
            // does not contain the requested privilege.
            windows_sys::Win32::Foundation::SetLastError(0);
            let ok = AdjustTokenPrivileges(token.raw(), 0, &privileges, 0, null_mut(), null_mut());
            let error = GetLastError();
            if ok != 0 && error == 0 {
                messages.push(format!("{name}: enabled"));
            } else if ok != 0 && error == ERROR_NOT_ALL_ASSIGNED {
                messages.push(format!("{name}: NOT HELD by this token"));
            } else {
                messages.push(format!("{name}: adjust failed ({error})"));
            }
        }
    }
    messages
}

fn duplicate_primary_token(source: HANDLE, label: &str) -> Result<OwnedHandle, String> {
    unsafe {
        let mut primary = null_handle();
        if DuplicateTokenEx(
            source,
            TOKEN_ALL_ACCESS,
            null_mut(),
            SecurityImpersonation,
            TokenPrimary,
            &mut primary,
        ) == 0
        {
            return Err(format!(
                "DuplicateTokenEx({label}) failed: {}",
                GetLastError()
            ));
        }
        Ok(OwnedHandle::new(primary))
    }
}

fn token_is_system(token: HANDLE) -> Result<bool, String> {
    // The first GetTokenInformation call obtains the required TOKEN_USER buffer
    // size. Allocate aligned storage before reading its SID pointer.
    let mut required = 0u32;
    unsafe {
        if GetTokenInformation(token, TokenUser, null_mut(), 0, &mut required) != 0
            || GetLastError() != windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER
        {
            return Err(format!(
                "GetTokenInformation(TokenUser) size query failed: {}",
                GetLastError()
            ));
        }
        if required < size_of::<*mut c_void>() as u32 || required > 64 * 1024 {
            return Err(format!(
                "GetTokenInformation(TokenUser) returned invalid size {required}"
            ));
        }
        let words = (required as usize).div_ceil(size_of::<usize>());
        let mut buffer = vec![0usize; words];
        let mut returned = 0u32;
        if GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * size_of::<usize>()) as u32,
            &mut returned,
        ) == 0
        {
            return Err(format!(
                "GetTokenInformation(TokenUser) failed: {}",
                GetLastError()
            ));
        }
        let sid = *(buffer.as_ptr().cast::<*mut c_void>());
        Ok(IsWellKnownSid(sid, WIN_LOCAL_SYSTEM_SID) != 0)
    }
}

fn token_session_id(token: HANDLE) -> Result<u32, String> {
    let mut session_id = u32::MAX;
    let mut returned = 0u32;
    if unsafe {
        GetTokenInformation(
            token,
            TokenSessionId,
            (&raw mut session_id).cast(),
            size_of::<u32>() as u32,
            &mut returned,
        )
    } == 0
    {
        Err(format!(
            "GetTokenInformation(TokenSessionId) failed: {}",
            unsafe { GetLastError() }
        ))
    } else if returned != size_of::<u32>() as u32 {
        Err(format!(
            "GetTokenInformation(TokenSessionId) returned {returned} bytes"
        ))
    } else {
        Ok(session_id)
    }
}

fn user_token(session_id: u32) -> Result<OwnedHandle, String> {
    unsafe {
        let mut raw = null_handle();
        if WTSQueryUserToken(session_id, &mut raw) == 0 {
            return Err(format!(
                "WTSQueryUserToken({session_id}) failed: {}",
                GetLastError()
            ));
        }
        // WTSQueryUserToken already returns a primary token suitable for
        // CreateProcessAsUserW. Try it without changing its DACL/access rights.
        Ok(OwnedHandle::new(raw))
    }
}

fn duplicated_user_token(session_id: u32) -> Result<OwnedHandle, String> {
    let token = user_token(session_id)?;
    duplicate_primary_token(token.raw(), "duplicated WTS user token")
}

fn system_token_for_session(session_id: u32) -> Result<OwnedHandle, String> {
    unsafe {
        let mut raw = null_handle();
        if windows_sys::Win32::System::Threading::OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_QUERY,
            &mut raw,
        ) == 0
        {
            return Err(format!(
                "OpenProcessToken(current process) failed: {}",
                GetLastError()
            ));
        }
        let source = OwnedHandle::new(raw);
        if !token_is_system(source.raw())? {
            return Err("The current process token is not LocalSystem".into());
        }
        let primary = duplicate_primary_token(source.raw(), "LocalSystem")?;
        let session = session_id;
        if SetTokenInformation(
            primary.raw(),
            TokenSessionId,
            (&raw const session).cast(),
            size_of::<u32>() as u32,
        ) == 0
        {
            return Err(format!(
                "SetTokenInformation(TokenSessionId={session_id}) failed: {}",
                GetLastError()
            ));
        }
        Ok(primary)
    }
}

fn winlogon_token(session_id: u32) -> Result<OwnedHandle, String> {
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(format!(
                "CreateToolhelp32Snapshot failed: {}",
                GetLastError()
            ));
        }
        let snapshot = OwnedHandle::new(snapshot);
        let mut entry: PROCESSENTRY32W = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot.raw(), &mut entry) != 0;
        while more {
            let image = wide_ptr_to_string(entry.szExeFile.as_ptr());
            if image.eq_ignore_ascii_case("winlogon.exe") {
                let mut process_session = u32::MAX;
                if ProcessIdToSessionId(entry.th32ProcessID, &mut process_session) != 0
                    && process_session == session_id
                {
                    let process =
                        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32ProcessID);
                    if is_null(process) {
                        return Err(format!(
                            "OpenProcess(winlogon.exe) failed: {}",
                            GetLastError()
                        ));
                    }
                    let process = OwnedHandle::new(process);
                    let mut raw = null_handle();
                    if windows_sys::Win32::System::Threading::OpenProcessToken(
                        process.raw(),
                        TOKEN_DUPLICATE | TOKEN_QUERY,
                        &mut raw,
                    ) == 0
                    {
                        return Err(format!(
                            "OpenProcessToken(winlogon.exe) failed: {}",
                            GetLastError()
                        ));
                    }
                    let source = OwnedHandle::new(raw);
                    if !token_is_system(source.raw())? {
                        return Err("winlogon.exe token is not LocalSystem".into());
                    }
                    return duplicate_primary_token(source.raw(), "winlogon.exe");
                }
            }
            more = Process32NextW(snapshot.raw(), &mut entry) != 0;
        }
        Err(format!("winlogon.exe not found in session {session_id}"))
    }
}

#[derive(Debug, Clone)]
pub struct LaunchRequest {
    /// Full command line, beginning with the quoted executable path.
    pub cmdline: String,
    /// Optional existing working directory. Empty directories are never passed.
    pub cwd: Option<String>,
    pub desktop: String,
    pub visible: bool,
}

impl LaunchRequest {
    pub fn new(cmdline: impl Into<String>) -> Self {
        Self {
            cmdline: cmdline.into(),
            cwd: None,
            desktop: "winsta0\\default".into(),
            visible: false,
        }
    }
}

/// Owns the process handle returned by CreateProcessAsUserW.
#[derive(Debug)]
pub struct LaunchedProcess(Option<HANDLE>);

impl LaunchedProcess {
    fn new(handle: HANDLE) -> Self {
        Self(Some(handle))
    }

    fn raw(&self) -> HANDLE {
        self.0.unwrap_or_else(null_handle)
    }

    /// Transfer process-handle ownership to an existing process manager.
    pub fn into_raw(mut self) -> HANDLE {
        self.0.take().unwrap_or_else(null_handle)
    }

    pub fn wait(&self, timeout: Duration) -> Result<bool, String> {
        let millis = timeout.as_millis().min(u32::MAX as u128) as u32;
        let result = unsafe { WaitForSingleObject(self.raw(), millis) };
        match result {
            windows_sys::Win32::Foundation::WAIT_OBJECT_0 => Ok(true),
            windows_sys::Win32::Foundation::WAIT_TIMEOUT => Ok(false),
            _ => Err(last_error("WaitForSingleObject")),
        }
    }

    pub fn exit_code(&self) -> Result<u32, String> {
        let mut code = 0;
        if unsafe { GetExitCodeProcess(self.raw(), &mut code) } == 0 {
            Err(last_error("GetExitCodeProcess"))
        } else if code == STILL_ACTIVE {
            Err("The process is still running".into())
        } else {
            Ok(code)
        }
    }

    pub fn terminate(&self, code: u32) -> Result<(), String> {
        if unsafe { TerminateProcess(self.raw(), code) } == 0 {
            Err(last_error("TerminateProcess"))
        } else {
            Ok(())
        }
    }
}

impl Drop for LaunchedProcess {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            unsafe { CloseHandle(handle) };
        }
    }
}

#[derive(Debug)]
pub struct LaunchOutcome {
    pub pid: u32,
    pub session: u32,
    pub via: String,
    pub log: Vec<String>,
    pub process: LaunchedProcess,
}

fn last_error(context: &str) -> String {
    format!("{context}: {}", std::io::Error::last_os_error())
}

fn application_name(command_line: &str) -> Option<String> {
    let command_line = command_line.trim_start();
    if let Some(quoted) = command_line.strip_prefix('"') {
        return quoted.split_once('"').map(|(path, _)| path.to_owned());
    }
    command_line.split_whitespace().next().map(str::to_owned)
}

fn launch_in_caller_session(request: &LaunchRequest) -> Result<LaunchOutcome, String> {
    let mut caller_session = u32::MAX;
    unsafe {
        if ProcessIdToSessionId(GetCurrentProcessId(), &mut caller_session) == 0 {
            return Err(last_error("ProcessIdToSessionId(caller control)"));
        }
        let mut raw = null_handle();
        if windows_sys::Win32::System::Threading::OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_QUERY,
            &mut raw,
        ) == 0
        {
            return Err(last_error("OpenProcessToken(caller control)"));
        }
        let source = OwnedHandle::new(raw);
        let token = duplicate_primary_token(source.raw(), "caller control")
            .map_err(|error| error.to_string())?;
        let token_session = token_session_id(token.raw())?;
        if token_session != caller_session {
            return Err(format!(
                "Caller control token belongs to session {token_session}, process is in session {caller_session}"
            ));
        }
        let mut log = vec![format!(
            "caller-session control target={caller_session}, token session={token_session}, CREATE_BREAKAWAY_FROM_JOB=true"
        )];
        let mut outcome = launch_with_token(
            "caller-control",
            token.raw(),
            request,
            caller_session,
            false,
            &mut log,
        )?;
        outcome.log = log;
        Ok(outcome)
    }
}

fn launch_with_token(
    label: &str,
    token: HANDLE,
    request: &LaunchRequest,
    target_session: u32,
    impersonate_target: bool,
    log: &mut Vec<String>,
) -> Result<LaunchOutcome, String> {
    let environment = match Environment::new(token) {
        Ok(environment) => Some(environment),
        Err(error) => {
            log.push(format!(
                "{label}: CreateEnvironmentBlock failed ({error}); trying without an environment"
            ));
            None
        }
    };
    // Try to detach from the manager job first. If an outer runner job prevents
    // breakaway, retry without that flag and keep the agent owned by the job/handle.
    let window_flags = if request.visible { 0 } else { CREATE_NO_WINDOW };
    let hidden_console_flags = (window_flags & !CREATE_NO_WINDOW) | CREATE_NEW_CONSOLE;
    let application = application_name(&request.cmdline)
        .ok_or_else(|| "Launch command line must begin with a quoted executable path".to_owned())?;
    if application.is_empty() || application.contains('\0') {
        return Err("Launch application path is invalid".into());
    }
    let application = wide(&application);
    let cwd = request.cwd.as_deref().map(wide);
    let cwd_ptr = cwd.as_ref().map_or(null(), |value| value.as_ptr());
    let mut last_failure = String::new();

    // Windows service launchers commonly request a fresh console for a process
    // in another interactive session. Try both breakaway modes with and without
    // a new console; the in-job variants are the fallback if an outer job blocks
    // CREATE_BREAKAWAY_FROM_JOB. No handles are inherited in any mode.
    let creation_modes = [
        (
            window_flags | CREATE_BREAKAWAY_FROM_JOB | CREATE_SUSPENDED,
            "suspended-default-breakaway",
        ),
        (window_flags | CREATE_SUSPENDED, "suspended-default-in-job"),
        (
            hidden_console_flags | CREATE_BREAKAWAY_FROM_JOB | CREATE_SUSPENDED,
            "suspended-new-console-breakaway",
        ),
        (
            hidden_console_flags | CREATE_SUSPENDED,
            "suspended-new-console-in-job",
        ),
    ];
    // If an environment block was created but Windows still denies process
    // creation, retry with a null environment as a separate diagnostic path.
    // Retry explicit, session-selected (empty), then inherited desktop choices.
    let environment_attempts = if environment.is_some() { 2 } else { 1 };
    for (creation_flags, creation_mode) in creation_modes {
        let breakaway = creation_flags & CREATE_BREAKAWAY_FROM_JOB != 0;
        for environment_attempt in 0..environment_attempts {
            let use_environment = environment_attempt == 0 && environment.is_some();
            let env_ptr = if use_environment {
                environment.as_ref().map_or(null(), Environment::as_ptr)
            } else {
                null()
            };
            let mut flags = creation_flags;
            if use_environment {
                flags |= CREATE_UNICODE_ENVIRONMENT;
            }
            for desktop in [Some(request.desktop.as_str()), Some(""), None] {
                let mut command_line = wide(&request.cmdline);
                let mut desktop_wide = desktop.map(wide);
                let mut startup: STARTUPINFOW = unsafe { zeroed() };
                startup.cb = size_of::<STARTUPINFOW>() as u32;
                startup.dwFlags = STARTF_USESHOWWINDOW;
                startup.wShowWindow = if request.visible { 1 } else { 0 };
                if let Some(value) = desktop_wide.as_mut() {
                    startup.lpDesktop = value.as_mut_ptr();
                }
                let mut process: PROCESS_INFORMATION = unsafe { zeroed() };
                if impersonate_target && unsafe { ImpersonateLoggedOnUser(token) } == 0 {
                    let error = last_error("ImpersonateLoggedOnUser(target)");
                    log.push(format!(
                    "{label}: impersonation=failed ({error}), creation={creation_mode}, desktop={desktop:?}, environment={}",
                    if use_environment { "block" } else { "none" }
                ));
                    last_failure = error;
                    continue;
                }
                let launched = unsafe {
                    CreateProcessAsUserW(
                        token,
                        application.as_ptr(),
                        command_line.as_mut_ptr(),
                        null(),
                        null(),
                        0,
                        flags,
                        env_ptr,
                        cwd_ptr,
                        &startup,
                        &mut process,
                    )
                };
                let launch_error = (launched == 0).then(|| last_error("CreateProcessAsUserW"));
                if impersonate_target && unsafe { RevertToSelf() } == 0 {
                    let error = last_error("RevertToSelf after CreateProcessAsUserW");
                    if launched != 0 {
                        unsafe {
                            CloseHandle(process.hThread);
                            TerminateProcess(process.hProcess, 1);
                            WaitForSingleObject(process.hProcess, 5_000);
                            CloseHandle(process.hProcess);
                        }
                    }
                    eprintln!(
                        "{label}: {error}; terminating manager to avoid leaked thread impersonation"
                    );
                    std::process::abort();
                }
                if let Some(error) = launch_error {
                    log.push(format!(
                    "{label}: {error}, creation={creation_mode}, desktop={desktop:?}, environment={}, impersonation={}, CREATE_BREAKAWAY_FROM_JOB={breakaway}",
                    if use_environment { "block" } else { "none" },
                    if impersonate_target { "target" } else { "none" }
                ));
                    last_failure = error;
                    continue;
                }

                let mut actual_session = u32::MAX;
                if unsafe { ProcessIdToSessionId(process.dwProcessId, &mut actual_session) } == 0 {
                    let error = last_error("ProcessIdToSessionId for launched child");
                    unsafe {
                        TerminateProcess(process.hProcess, 1);
                        WaitForSingleObject(process.hProcess, 5_000);
                        CloseHandle(process.hThread);
                        CloseHandle(process.hProcess);
                    }
                    log.push(format!(
                        "{label}: created PID {} but {error}",
                        process.dwProcessId
                    ));
                    last_failure = error;
                    continue;
                }
                if actual_session != target_session {
                    unsafe {
                        TerminateProcess(process.hProcess, 1);
                        WaitForSingleObject(process.hProcess, 5_000);
                        CloseHandle(process.hThread);
                        CloseHandle(process.hProcess);
                    }
                    let error = format!(
                        "CreateProcessAsUserW created PID {} in session {actual_session}, expected {target_session}",
                        process.dwProcessId
                    );
                    log.push(format!("{label}: {error}"));
                    last_failure = error;
                    continue;
                }
                let mut in_job = 0;
                let child_job_membership =
                    if unsafe { IsProcessInJob(process.hProcess, null_handle(), &mut in_job) } == 0
                    {
                        None
                    } else {
                        Some(in_job != 0)
                    };
                if unsafe { ResumeThread(process.hThread) } == u32::MAX {
                    let error = last_error("ResumeThread(cross-session child)");
                    unsafe {
                        TerminateProcess(process.hProcess, 1);
                        WaitForSingleObject(process.hProcess, 5_000);
                        CloseHandle(process.hThread);
                        CloseHandle(process.hProcess);
                    }
                    log.push(format!("{label}: {error}"));
                    last_failure = error;
                    continue;
                }
                unsafe { CloseHandle(process.hThread) };
                let pid = process.dwProcessId;
                log.push(format!(
                "{label}: CreateProcessAsUserW OK pid={pid} session={actual_session} creation={creation_mode} desktop={desktop:?} environment={} impersonation={} CREATE_BREAKAWAY_FROM_JOB={breakaway} child_in_job={child_job_membership:?}",
                if use_environment { "block" } else { "none" },
                if impersonate_target { "target" } else { "none" }
            ));
                return Ok(LaunchOutcome {
                    pid,
                    session: actual_session,
                    via: label.into(),
                    log: Vec::new(),
                    process: LaunchedProcess::new(process.hProcess),
                });
            }
        }
    }
    Err(last_failure)
}

pub fn launch_in_session(
    session_id: u32,
    request: &LaunchRequest,
) -> Result<LaunchOutcome, String> {
    if session_id == 0 {
        return Err("Session 0 is not an interactive launch target".into());
    }
    if request.cmdline.trim().is_empty() {
        return Err("Launch command line is empty".into());
    }
    if request.cmdline.contains('\0') || request.desktop.contains('\0') {
        return Err("Launch command line and desktop must not contain NUL characters".into());
    }
    if request.cmdline.encode_utf16().count() + 1 > MAX_COMMAND_LINE_UNITS {
        return Err("Launch command line exceeds the Windows limit".into());
    }
    if let Some(cwd) = request.cwd.as_deref()
        && (cwd.is_empty() || !Path::new(cwd).is_dir())
    {
        return Err(format!("Launch working directory does not exist: {cwd}"));
    }
    if request.desktop.encode_utf16().count() > 256 {
        return Err("Launch desktop name is too long".into());
    }

    let mut log = Vec::new();
    let mut caller_session = u32::MAX;
    unsafe {
        if ProcessIdToSessionId(GetCurrentProcessId(), &mut caller_session) != 0 {
            log.push(format!(
                "caller session={caller_session}, target session={session_id}"
            ));
        } else {
            log.push(last_error("ProcessIdToSessionId(caller)"));
        }
        let mut in_job = 0;
        if IsProcessInJob(GetCurrentProcess(), null_handle(), &mut in_job) != 0 {
            log.push(format!("caller is in a Windows job={}", in_job != 0));
        } else {
            log.push(last_error("IsProcessInJob(caller)"));
        }
    }
    log.extend(enable_privileges(&[
        "SeTcbPrivilege",
        "SeAssignPrimaryTokenPrivilege",
        "SeIncreaseQuotaPrivilege",
        "SeImpersonatePrivilege",
        "SeDebugPrivilege",
    ]));

    let sessions = list_sessions().map_err(|error| {
        format!(
            "Cannot validate target session {session_id}: {error}\n  {}",
            log.join("\n  ")
        )
    })?;
    match sessions.iter().find(|session| session.id == session_id) {
        Some(session) => {
            log.push(format!(
                "target state={} name={}",
                state_name(session.state),
                session.name
            ));
            if !matches!(session.state, 0 | 1 | 3 | 4 | 5) {
                return Err(format!(
                    "Session {session_id} is not launchable (state {}):\n  {}",
                    state_name(session.state),
                    log.join("\n  ")
                ));
            }
        }
        None => {
            return Err(format!(
                "Session {session_id} was not found:\n  {}",
                log.join("\n  ")
            ));
        }
    }

    let mut last_failure = String::new();
    type TokenFactory = fn(u32) -> Result<OwnedHandle, String>;
    let token_factories: [(&str, TokenFactory, bool); 7] = [
        ("user-wts-impersonated", user_token, true),
        ("user-wts-primary", user_token, false),
        ("user-duplicated-impersonated", duplicated_user_token, true),
        ("user-duplicated", duplicated_user_token, false),
        ("system-impersonated", system_token_for_session, true),
        ("system", system_token_for_session, false),
        ("winlogon", winlogon_token, false),
    ];
    for (label, token_factory, impersonate_target) in token_factories {
        let token = match token_factory(session_id) {
            Ok(token) => token,
            Err(error) => {
                log.push(format!("{label} token unavailable: {error}"));
                last_failure = error;
                continue;
            }
        };
        match token_session_id(token.raw()) {
            Ok(actual) if actual == session_id => {
                log.push(format!("{label} token session={actual}"));
            }
            Ok(actual) => {
                let error =
                    format!("{label} token belongs to session {actual}, expected {session_id}");
                log.push(error.clone());
                last_failure = error;
                continue;
            }
            Err(error) => {
                log.push(format!(
                    "{label} token session could not be verified: {error}"
                ));
                last_failure = error;
                continue;
            }
        }
        match launch_with_token(
            label,
            token.raw(),
            request,
            session_id,
            impersonate_target,
            &mut log,
        ) {
            Ok(mut outcome) => {
                outcome.log = log;
                return Ok(outcome);
            }
            Err(error) => last_failure = error,
        }
    }
    Err(format!(
        "Could not launch process in session {session_id}; last failure: {last_failure}\n  {}",
        log.join("\n  ")
    ))
}

/// Produce runtime diagnostics without capturing child output through inherited
/// pipes. The target-session identity is written by cmd.exe directly to a file.
pub fn session_diagnostics(session_id: u32) -> Vec<String> {
    let mut result = Vec::new();
    let diagnostics_dir = Path::new(r"C:\ProgramData\fmngweb-diag");
    if !diagnostics_dir.is_dir() {
        result.push(format!(
            "Session diagnostic skipped: {} is not provisioned; the smoke task must create it and grant write access before launch",
            diagnostics_dir.display()
        ));
        return result;
    }
    match list_sessions() {
        Ok(sessions) => match sessions.iter().find(|session| session.id == session_id) {
            Some(session) => {
                result.push(format!(
                    "Session diagnostic target state={} name={}",
                    state_name(session.state),
                    session.name
                ));
                if matches!(session.state, 4 | 5) {
                    result.push(format!(
                        "Session diagnostic skipped: session state {} is not Active",
                        state_name(session.state)
                    ));
                    return result;
                }
            }
            None => result.push(format!(
                "Session diagnostic: target {session_id} not listed"
            )),
        },
        Err(error) => result.push(format!("Session diagnostic: {error}")),
    }
    let output = format!(r#"C:\ProgramData\fmngweb-diag\whoami-session-{session_id}.txt"#);
    let command =
        format!(r#""C:\Windows\System32\cmd.exe" /d /s /c "whoami /all > {output} 2>&1""#);
    let mut request = LaunchRequest::new(command);
    request.cwd = Some(r#"C:\Windows\System32"#.to_owned());
    match launch_in_session(session_id, &request) {
        Ok(outcome) => {
            result.extend(outcome.log.iter().cloned());
            result.push(format!(
                "Session diagnostic whoami output: {output}; launch via={} pid={} session={}",
                outcome.via, outcome.pid, outcome.session
            ));
            match outcome.process.wait(Duration::from_secs(10)) {
                Ok(true) => match outcome.process.exit_code() {
                    Ok(code) => result.push(format!("Session diagnostic cmd.exe exit code={code}")),
                    Err(error) => result.push(error),
                },
                Ok(false) => {
                    result.push("Session diagnostic cmd.exe timed out; terminating it".into());
                    if let Err(error) = outcome.process.terminate(1) {
                        result.push(error);
                    }
                }
                Err(error) => result.push(error),
            }
        }
        Err(error) => result.push(format!("Session diagnostic whoami launch failed: {error}")),
    }

    let caller_output = r#"C:\ProgramData\fmngweb-diag\whoami-caller.txt"#;
    let caller_command =
        format!(r#""C:\Windows\System32\cmd.exe" /d /s /c "whoami /all > {caller_output} 2>&1""#);
    let mut caller_request = LaunchRequest::new(caller_command);
    caller_request.cwd = Some(r#"C:\Windows\System32"#.to_owned());
    match launch_in_caller_session(&caller_request) {
        Ok(outcome) => {
            result.extend(outcome.log.iter().cloned());
            result.push(format!(
                "Session diagnostic caller-session control launched pid={} session={}; output={caller_output}",
                outcome.pid, outcome.session
            ));
            match outcome.process.wait(Duration::from_secs(10)) {
                Ok(true) => match outcome.process.exit_code() {
                    Ok(code) => {
                        result.push(format!("Caller-session control cmd.exe exit code={code}"))
                    }
                    Err(error) => result.push(error),
                },
                Ok(false) => {
                    result.push("Caller-session control cmd.exe timed out; terminating it".into());
                    if let Err(error) = outcome.process.terminate(1) {
                        result.push(error);
                    }
                }
                Err(error) => result.push(error),
            }
        }
        Err(error) => result.push(format!("Caller-session control launch failed: {error}")),
    }
    result
}

// ---------------------------------------------------------------------------
// Task Scheduler broker
// ---------------------------------------------------------------------------
// In some environments (such as a LocalSystem service in session 0 of a
// locked-down VM) CreateProcessAsUserW is denied even with every required
// privilege, a correct desktop ACL and a token that names the target session.
// Task Scheduler can still start work in that session: RunEx with
// TASK_RUN_USE_SESSION_ID starts a registered task interactively as the user
// logged on there. The COM interfaces are declared narrowly and called through
// IDispatch, so no COM toolchain or extra crate is required.

const CLSID_TASK_SCHEDULER: GUID = GUID::from_u128(0x0f87369f_a4e5_4cfc_bd3e_73e6154572dd);
const IID_ITASK_SERVICE: GUID = GUID::from_u128(0x2faba4c7_4da9_4013_9697_20cc3fd40f85);
const IID_NULL: GUID = GUID::from_u128(0);
const LOCALE_USER_DEFAULT: u32 = 0x0400;
const TASK_RUN_USE_SESSION_ID: i32 = 0x4;
const TASK_LOGON_INTERACTIVE_TOKEN: i32 = 3;
const TASK_CREATE: i32 = 0x2;
const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;
const TASK_XML_TEMPLATE: &str = r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>WinMNG session agent launcher</Description>
  </RegistrationInfo>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{command}</Command>
      <Arguments>{arguments}</Arguments>
      <WorkingDirectory>{cwd}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>
"#;

/// IDispatch vtable, declared locally because windows-sys exposes only the
/// free COM functions and constants for this SDK version.
#[repr(C)]
struct IDispatchVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_type_info_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
    get_type_info: unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32,
    get_ids_of_names: unsafe extern "system" fn(
        *mut c_void,
        *const GUID,
        *const *const u16,
        u32,
        u32,
        *mut i32,
    ) -> i32,
    invoke: unsafe extern "system" fn(
        *mut c_void,
        i32,
        *const GUID,
        u32,
        u16,
        *mut DISPPARAMS,
        *mut VARIANT,
        *mut EXCEPINFO,
        *mut u32,
    ) -> i32,
}

/// Owned reference to an `IDispatch`-based COM interface.
struct ComPtr(*mut c_void);

impl ComPtr {
    fn vtable(&self) -> &IDispatchVtbl {
        // COM guarantees the object starts with a pointer to its vtable, which
        // begins with the IUnknown/IDispatch slots and lives as long as the
        // object does.
        unsafe { &**self.0.cast::<*const IDispatchVtbl>() }
    }

    fn disp_id(&self, name: &str) -> Result<i32, String> {
        let name = wide(name);
        let names = [name.as_ptr()];
        let mut id = 0i32;
        let hr = unsafe {
            (self.vtable().get_ids_of_names)(
                self.0,
                &IID_NULL,
                names.as_ptr(),
                1,
                LOCALE_USER_DEFAULT,
                &mut id,
            )
        };
        if hr < 0 {
            Err(format!("COM GetIDsOfNames({name:?}) failed: {hr:#010x}"))
        } else {
            Ok(id)
        }
    }

    /// Call a method. Arguments are in declaration order; IDispatch receives
    /// them reversed.
    fn call(&self, name: &str, args: &[VariantArg]) -> Result<VariantArg, String> {
        self.invoke(name, args, DISPATCH_METHOD)
    }

    fn property(&self, name: &str) -> Result<VariantArg, String> {
        self.invoke(name, &[], DISPATCH_PROPERTYGET)
    }

    fn invoke(&self, name: &str, args: &[VariantArg], flags: u16) -> Result<VariantArg, String> {
        let id = self.disp_id(name)?;
        // IDispatch receives arguments in reverse declaration order:
        // rgvarg[0] is the last parameter.
        let mut values: Vec<VARIANT> = args.iter().rev().map(VariantArg::to_variant).collect();
        let mut params = DISPPARAMS {
            rgvarg: values.as_mut_ptr(),
            rgdispidNamedArgs: null_mut(),
            cArgs: values.len() as u32,
            cNamedArgs: 0,
        };
        let mut result: VARIANT = unsafe { zeroed() };
        let mut exception: EXCEPINFO = unsafe { zeroed() };
        let mut argument_error = 0u32;
        let hr = unsafe {
            (self.vtable().invoke)(
                self.0,
                id,
                &IID_NULL,
                LOCALE_USER_DEFAULT,
                flags,
                &mut params,
                &mut result,
                &mut exception,
                &mut argument_error,
            )
        };
        for value in &mut values {
            clear_argument(value);
        }
        if hr < 0 {
            return Err(format!(
                "COM {name} failed: {hr:#010x}{}",
                if argument_error != 0 {
                    format!(" (argument {argument_error})")
                } else {
                    String::new()
                }
            ));
        }
        Ok(take_result(&mut result))
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { (self.vtable().release)(self.0) };
        }
    }
}

enum VariantArg {
    Empty,
    Null,
    /// A NULL BSTR: the parameter type is BSTR but no value is given.
    NullBstr,
    I32(i32),
    String(String),
    Dispatch(*mut c_void),
}

impl VariantArg {
    fn to_variant(&self) -> VARIANT {
        let mut variant: VARIANT = unsafe { zeroed() };
        let inner = unsafe { &mut variant.Anonymous.Anonymous };
        inner.vt = match self {
            VariantArg::Empty => VT_EMPTY,
            VariantArg::Null => VT_NULL,
            VariantArg::NullBstr | VariantArg::String(_) => VT_BSTR,
            VariantArg::I32(_) => VT_I4,
            VariantArg::Dispatch(_) => VT_DISPATCH,
        };
        match self {
            VariantArg::Empty | VariantArg::Null => {}
            VariantArg::NullBstr => inner.Anonymous.bstrVal = null_mut(),
            VariantArg::I32(value) => inner.Anonymous.lVal = *value,
            VariantArg::String(value) => unsafe {
                let value = wide(value);
                inner.Anonymous.bstrVal = SysAllocString(value.as_ptr());
            },
            VariantArg::Dispatch(pointer) => inner.Anonymous.pdispVal = *pointer,
        }
        variant
    }
}

/// Free values this module allocated, but never a borrowed interface pointer.
fn clear_argument(value: &mut VARIANT) {
    let vt = unsafe { value.Anonymous.Anonymous.vt };
    if vt != VT_DISPATCH {
        unsafe { VariantClear(value) };
    }
}

fn take_result(result: &mut VARIANT) -> VariantArg {
    let vt = unsafe { result.Anonymous.Anonymous.vt };
    match vt {
        VT_BSTR => {
            let bstr = unsafe { result.Anonymous.Anonymous.Anonymous.bstrVal };
            let text = bstr_to_string(bstr.cast_mut());
            unsafe {
                SysFreeString(bstr);
                result.Anonymous.Anonymous.vt = VT_EMPTY;
            }
            VariantArg::String(text)
        }
        VT_DISPATCH => {
            // The returned reference is now owned by the ComPtr, not the
            // VARIANT, so it must not be cleared here.
            let pointer = unsafe { result.Anonymous.Anonymous.Anonymous.pdispVal };
            VariantArg::Dispatch(pointer)
        }
        VT_I4 => VariantArg::I32(unsafe { result.Anonymous.Anonymous.Anonymous.lVal }),
        _ => {
            unsafe { VariantClear(result) };
            VariantArg::Empty
        }
    }
}

fn bstr_to_string(value: *mut u16) -> String {
    if value.is_null() {
        return String::new();
    }
    // BSTR values are null-terminated and bounded by their allocation, but
    // keep the same hard limit used for other OS-owned strings.
    unsafe { wide_ptr_to_string(value) }
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// COM apartment and the connected Task Scheduler root folder.
struct TaskScheduler {
    // Declared first so Rust drops it (releases ITaskFolder) before
    // `_apartment` runs CoUninitialize in its Drop. The field is held only
    // for that side effect, hence the underscore name.
    folder: ComPtr,
    _apartment: ComApartment,
}

/// Owned COM apartment token; releases COM after all interface pointers.
struct ComApartment(bool);

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

impl TaskScheduler {
    fn connect() -> Result<Self, String> {
        // Use a multithreaded apartment: callers may be any thread and no
        // message loop is available. RPC_E_CHANGED_MODE means COM was already
        // initialized in another mode; then this code must not uninitialize it.
        let hr = unsafe { CoInitializeEx(null(), COINIT_MULTITHREADED as u32) };
        if hr < 0 && hr != RPC_E_CHANGED_MODE {
            return Err(format!("CoInitializeEx failed: {hr:#010x}"));
        }
        // S_FALSE means COM was already initialized by the caller; only
        // balance the apartment when this call created it.
        let uninitialize = hr == 0;
        let result = (|| {
            let mut service: *mut c_void = null_mut();
            let hr = unsafe {
                CoCreateInstance(
                    &CLSID_TASK_SCHEDULER,
                    null_mut(),
                    CLSCTX_SERVER,
                    &IID_ITASK_SERVICE,
                    &mut service,
                )
            };
            if hr < 0 || service.is_null() {
                return Err(format!(
                    "CoCreateInstance(TaskScheduler) failed: {hr:#010x}"
                ));
            }
            let service = ComPtr(service);
            service.call(
                "Connect",
                &[
                    VariantArg::Empty,
                    VariantArg::Empty,
                    VariantArg::Empty,
                    VariantArg::Empty,
                ],
            )?;
            let folder = service.call("GetFolder", &[VariantArg::String("\\".into())])?;
            let folder = match folder {
                VariantArg::Dispatch(pointer) => ComPtr(pointer),
                _ => return Err("ITaskService::GetFolder returned no folder".into()),
            };
            Ok(Self {
                folder,
                _apartment: ComApartment(uninitialize),
            })
        })();
        if result.is_err() && uninitialize {
            unsafe { CoUninitialize() };
        }
        result
    }

    fn task(&self, name: &str) -> Result<ComPtr, String> {
        match self
            .folder
            .call("GetTask", &[VariantArg::String(format!("\\{name}"))])?
        {
            VariantArg::Dispatch(pointer) => Ok(ComPtr(pointer)),
            _ => Err("ITaskFolder::GetTask returned no task".into()),
        }
    }

    fn delete(&self, name: &str) -> Result<(), String> {
        self.folder
            .call(
                "DeleteTask",
                &[VariantArg::String(name.into()), VariantArg::I32(0)],
            )
            .map(|_| ())
    }

    fn register(&self, name: &str, xml: &str, user: &str) -> Result<ComPtr, String> {
        // Argument order is path, xml, flags, user, password, logon type, sddl.
        let result = self.folder.call(
            "RegisterTask",
            &[
                VariantArg::String(name.into()),
                VariantArg::String(xml.into()),
                VariantArg::I32(TASK_CREATE),
                VariantArg::String(user.into()),
                VariantArg::Empty,
                VariantArg::I32(TASK_LOGON_INTERACTIVE_TOKEN),
                VariantArg::Empty,
            ],
        )?;
        match result {
            VariantArg::Dispatch(pointer) => Ok(ComPtr(pointer)),
            _ => Err("ITaskFolder::RegisterTask returned no task".into()),
        }
    }
}

/// Resolve the account name of the user logged on to a session.
fn interactive_user_name(session_id: u32) -> Result<String, String> {
    let token = user_token(session_id)?;
    let mut required = 0u32;
    unsafe {
        if GetTokenInformation(token.raw(), TokenUser, null_mut(), 0, &mut required) != 0
            || GetLastError() != windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER
        {
            return Err(format!(
                "GetTokenInformation(TokenUser) size query failed: {}",
                GetLastError()
            ));
        }
        if required < size_of::<*mut c_void>() as u32 || required > 64 * 1024 {
            return Err(format!(
                "GetTokenInformation(TokenUser) returned invalid size {required}"
            ));
        }
        let words = (required as usize).div_ceil(size_of::<usize>());
        let mut buffer = vec![0usize; words];
        let mut returned = 0u32;
        if GetTokenInformation(
            token.raw(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * size_of::<usize>()) as u32,
            &mut returned,
        ) == 0
        {
            return Err(format!(
                "GetTokenInformation(TokenUser) failed: {}",
                GetLastError()
            ));
        }
        // The SID points into `buffer`; resolve it before the buffer is freed.
        let sid = *(buffer.as_ptr().cast::<*mut c_void>());
        lookup_account_name(sid)
            .ok_or_else(|| format!("Cannot resolve the account name for session {session_id}"))
    }
}

fn lookup_account_name(sid: *mut c_void) -> Option<String> {
    let (mut name_len, mut domain_len, mut use_type) = (0u32, 0u32, 0i32);
    unsafe {
        windows_sys::Win32::Security::LookupAccountSidW(
            null(),
            sid,
            null_mut(),
            &mut name_len,
            null_mut(),
            &mut domain_len,
            &mut use_type,
        );
    }
    if name_len == 0 || name_len > 32_768 || domain_len > 32_768 {
        return None;
    }
    let mut name = vec![0u16; name_len as usize];
    let mut domain = vec![0u16; domain_len as usize];
    if unsafe {
        windows_sys::Win32::Security::LookupAccountSidW(
            null(),
            sid,
            name.as_mut_ptr(),
            &mut name_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut use_type,
        )
    } == 0
    {
        return None;
    }
    let name = String::from_utf16_lossy(&name[..name_len as usize]);
    let domain = String::from_utf16_lossy(&domain[..domain_len as usize]);
    Some(if domain.is_empty() {
        name
    } else {
        format!("{domain}\\{name}")
    })
}

fn task_xml(user: &str, application: &str, arguments: &str, cwd: &str) -> String {
    TASK_XML_TEMPLATE
        .replace("{user}", &xml_escape(user))
        .replace("{command}", &xml_escape(application))
        .replace("{arguments}", &xml_escape(arguments))
        .replace("{cwd}", &xml_escape(cwd))
}

/// Start a process in an interactive session through Task Scheduler.
///
/// The registered task stays in place while the child runs and is returned by
/// name so the caller can stop and delete it. This broker is a fallback for
/// hosts where a direct CreateProcessAsUserW is denied.
pub fn launch_via_task_scheduler(
    session_id: u32,
    application: &str,
    arguments: &str,
    cwd: Option<&str>,
) -> Result<String, String> {
    let user = interactive_user_name(session_id)?;
    let scheduler = TaskScheduler::connect()?;
    let name = format!("WinMNG-SessionAgent-{session_id}");
    // A previous instance (for example after a crash) would block a fresh
    // registration and could keep an old agent alive: stop and delete it.
    if let Ok(previous) = scheduler.task(&name) {
        let _ = previous.call("Stop", &[VariantArg::I32(0)]);
        let _ = scheduler.delete(&name);
    }
    let cwd = cwd.unwrap_or_default();
    let xml = task_xml(&user, application, arguments, cwd);
    let task = scheduler.register(&name, &xml, &user)?;
    let running = task.call(
        "RunEx",
        &[
            VariantArg::Null,
            VariantArg::I32(TASK_RUN_USE_SESSION_ID),
            VariantArg::I32(session_id as i32),
            VariantArg::NullBstr,
        ],
    )?;
    match running {
        VariantArg::Dispatch(pointer) => {
            // The IRunningTask reference is not needed once the task runs.
            // Own it in a ComPtr so exactly one Release happens on drop.
            drop(ComPtr(pointer));
            Ok(name)
        }
        _ => Err("IRegisteredTask::RunEx returned no running task".into()),
    }
}

/// Whether a task registered by `launch_via_task_scheduler` still runs.
///
/// `IRegisteredTask::State` reports TASK_STATE_RUNNING (4) while the agent
/// started by `RunEx` lives. Any failure to query it is treated as "not
/// running", so a crashed agent is relaunched instead of reused forever.
pub fn task_scheduler_agent_running(task_name: &str) -> bool {
    let Ok(scheduler) = TaskScheduler::connect() else {
        return false;
    };
    let Ok(task) = scheduler.task(task_name) else {
        return false;
    };
    // The automation member is the State property, not a GetState method.
    // Querying a nonexistent method makes a healthy task look dead and causes
    // ensure_agent to replace its live endpoint with the next proposed port.
    matches!(task.property("State"), Ok(VariantArg::I32(4)))
}

/// Stop and delete a task registered by `launch_via_task_scheduler`.
pub fn stop_task_scheduler_agent(task_name: &str) -> Result<(), String> {
    let scheduler = TaskScheduler::connect()?;
    let task = scheduler.task(task_name)?;
    let _ = task.call("Stop", &[VariantArg::I32(0)]);
    scheduler.delete(task_name)
}

#[cfg(test)]
mod tests {
    use super::application_name;
    #[cfg(windows)]
    use super::task_xml;

    #[test]
    fn extracts_the_executable_path_without_reinterpreting_arguments() {
        assert_eq!(
            application_name(r#"  "C:\Program Files\WinMNG\winmng.exe" --agent-session 2"#),
            Some(r#"C:\Program Files\WinMNG\winmng.exe"#.into())
        );
        assert_eq!(
            application_name(r#"C:\Windows\System32\cmd.exe /d /c whoami"#),
            Some(r#"C:\Windows\System32\cmd.exe"#.into())
        );
        assert_eq!(application_name("  "), None);
        assert_eq!(application_name("\"unterminated"), None);
    }

    #[test]
    fn task_xml_escapes_values_and_keeps_interactive_principal() {
        let xml = task_xml(
            r"DOMAIN\user & co",
            r"C:\Program Files\WinMNG & Tools\winmng.exe",
            "--agent-session 2 --agent-token abc",
            r"C:\Program Files\WinMNG",
        );
        assert!(xml.contains("<UserId>DOMAIN\\user &amp; co</UserId>"));
        assert!(xml.contains("<LogonType>InteractiveToken</LogonType>"));
        assert!(
            xml.contains("<Command>C:\\Program Files\\WinMNG &amp; Tools\\winmng.exe</Command>")
        );
        assert!(xml.contains("<Arguments>--agent-session 2 --agent-token abc</Arguments>"));
        assert!(xml.contains("<WorkingDirectory>C:\\Program Files\\WinMNG</WorkingDirectory>"));
        assert!(!xml.contains("{user}") && !xml.contains("{command}"));
    }
}
