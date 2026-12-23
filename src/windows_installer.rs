//! Silent MSI handoff. A short-lived SCM worker, not a shell descendant, owns
//! the transaction. In particular, stopping WinMNG must not kill its updater.
//!
//! Installation choices remain owned by the MSI. This module never loads,
//! migrates, copies or writes the user's configuration/credentials/data.
use std::path::Path;

pub fn launch(
    msi: &Path,
    root: Option<&Path>,
    log: Option<&Path>,
) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    {
        native::launch(msi, root, log).map_err(Into::into)
    }
    #[cfg(not(windows))]
    {
        let _ = (msi, root, log);
        Err("--install-msi requires Windows".into())
    }
}

pub fn worker(directory: &Path) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    {
        native::worker(directory).map_err(Into::into)
    }
    #[cfg(not(windows))]
    {
        let _ = directory;
        Err("--install-msi-worker requires Windows SCM".into())
    }
}

#[cfg(windows)]
pub use native::{initialize_context, prepare_process_environment, shell_context, stop_requested};

/// A token-preserving console restart must not trigger a second automatic
/// LocalSystem handoff and lose its one-shot listener acknowledgement.
pub fn is_console_restart() -> bool {
    #[cfg(windows)]
    {
        native::is_console_restart()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(any(windows, test))]
mod contract {
    use serde::{Deserialize, Serialize};
    use std::{
        io,
        path::{Path, PathBuf},
    };

    pub const CONTEXT_ENV: &str = "WINMNG_INSTALL_CONTEXT";
    pub const READY_ENV: &str = "WINMNG_INSTALL_READY_EVENT";
    pub const UPGRADE_CODE: &str = "{57E9B911-2C44-49B3-A1E5-9CC639865016}";

    #[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
    pub struct Installed {
        pub install_folder: std::path::PathBuf,
        pub data_folder: std::path::PathBuf,
        pub service: bool,
        pub path: bool,
    }

    #[derive(Clone, Deserialize, Serialize)]
    pub struct Owner {
        pub pid: u32,
        pub created: u64,
        pub executable: PathBuf,
    }

    #[derive(Clone, Deserialize, Serialize)]
    pub struct Context {
        pub pid: u32,
        pub created: u64,
        pub executable: std::path::PathBuf,
        pub root: std::path::PathBuf,
        pub cwd: std::path::PathBuf,
        pub args: Vec<String>,
        pub environment: Vec<(String, String)>,
        pub service: bool,
        pub stop_event: String,
        pub desktop: String,
        pub owner: Option<Owner>,
    }

    // CreateProcessW's limit includes the terminating NUL, in UTF-16 units.
    pub const MAX_MSI_COMMAND_LINE: usize = 32767;

    /// Lexical check only; plain_path also resolves/checks filesystem identity.
    /// Raw MSI quoting is safe only for ordinary, absolute local paths without
    /// quotes/control characters. Backslashes and shell metacharacters that are
    /// legal in filenames remain literal: no shell or CRT escaping is involved.
    pub fn msi_path(path: &Path) -> io::Result<&str> {
        let text = path.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Installer paths must be valid Unicode",
            )
        })?;
        if text.chars().any(|ch| ch.is_control() || ch == '"') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Installer paths must not contain control characters or double quotes",
            ));
        }
        if !text.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            || text.as_bytes().get(1) != Some(&b':')
            || !text
                .as_bytes()
                .get(2)
                .is_some_and(|ch| matches!(ch, b'\\' | b'/'))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "MSI updates require absolute local drive-letter paths",
            ));
        }
        if text[3..].contains(['<', '>', ':', '"', '|', '?', '*'])
            || text[3..]
                .split(['\\', '/'])
                .any(|part| part.ends_with(['.', ' ']))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Installer paths must use ordinary Windows filenames, without wildcards, alternate streams or trailing dots/spaces",
            ));
        }
        Ok(text)
    }

    /// Already serialized for CommandExt::raw_arg, NOT Command::arg/args.
    /// MSI requires PROPERTY="value" (and PROPERTY="" to clear a value), not
    /// CRT-style "PROPERTY=value" or backslash-escaped quotes/backslashes.
    /// Package/log filenames use MSI's quoted-path syntax too.
    ///
    /// Deliberately do not forward caller argv or override saved installation
    /// choices. AppSearch has restored these since MSI v2.0.1. The executable
    /// is used only to bound the full command line that std constructs.
    pub fn msi_arguments(
        executable: &Path,
        msi: &Path,
        log: &Path,
        fresh_root: Option<&Path>,
    ) -> io::Result<String> {
        let executable = msi_path(executable)?;
        let (root_prefix, root, root_suffix) = if let Some(root) = fresh_root {
            (r#" DATADIR=""#, msi_path(root)?, "\"")
        } else {
            ("", "", "")
        };
        let parts = [
            r#"/i ""#,
            msi_path(msi)?,
            r#"" /qn /norestart REBOOT=ReallySuppress MSIRESTARTMANAGERCONTROL=DisableShutdown WINMNG_PASSWORD="" WINMNG_RELAY_MODE=none /L*v ""#,
            msi_path(log)?,
            "\"",
            root_prefix,
            root,
            root_suffix,
        ];
        // std quotes argv[0] and inserts one space before our single raw_arg.
        // Reserve those three units and the NUL before allocating the result.
        if std::iter::once(executable)
            .chain(parts)
            .flat_map(str::encode_utf16)
            .take(MAX_MSI_COMMAND_LINE)
            .count()
            > MAX_MSI_COMMAND_LINE - 4
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Windows Installer command line exceeds 32767 UTF-16 units including its terminator",
            ));
        }
        Ok(parts.concat())
    }

    pub fn successful_exit(code: i32) -> bool {
        matches!(code, 0 | 1641 | 3010)
    }

    /// A diagnostic publication failure must never skip restarting an app
    /// that the transaction already stopped. Preserve both errors if needed.
    pub fn restart_after_publication(
        publication: io::Result<()>,
        restart: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let restarted = restart();
        match (publication, restarted) {
            (Ok(()), result) => result,
            (Err(error), Ok(())) => Err(io::Error::other(format!(
                "WinMNG restarted, but status publication failed: {error}"
            ))),
            (Err(error), Err(recovery)) => Err(io::Error::other(format!(
                "Status publication failed: {error}; restart: {recovery}"
            ))),
        }
    }

    pub fn selected_root(
        explicit: Option<PathBuf>,
        source: Option<&Context>,
        previous: Option<&Installed>,
        same: impl Fn(&Path, &Path) -> io::Result<bool>,
    ) -> io::Result<Option<PathBuf>> {
        if let (Some(root), Some(context)) = (&explicit, source)
            && !same(root, &context.root)?
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--root differs from the originating WinMNG root; data is never migrated implicitly",
            ));
        }
        let selected = explicit.or_else(|| source.map(|context| context.root.clone()));
        if let Some(previous) = previous
            && previous.service
            && let Some(root) = &selected
            && !same(root, &previous.data_folder)?
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--root/originating shell differs from the installed service DATADIR; use that service's root. Existing data was not changed.",
            ));
        }
        Ok(selected)
    }

    /// Only persistent server options may be replayed, never an installer,
    /// credential command, SCM entry point, elevation request or detach flag.
    pub fn restart_arguments(
        args: impl IntoIterator<Item = String>,
        root: &Path,
        host: &str,
        port: u16,
    ) -> Vec<String> {
        let mut out = Vec::new();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--root" => {
                    let _ = args.next();
                }
                "--host" | "--port" | "--server" | "--protocol" | "--tls-cert" | "--tls-key"
                | "--remote-backend" | "--remote-fps" | "--remote-quality" | "--remote-scale" => {
                    if let Some(value) = args.next() {
                        out.extend([arg, value]);
                    }
                }
                "--outbound-only" | "--allow-remote-input" | "--add-path" => out.push(arg),
                _ => {}
            }
        }
        // Include resolved HOST/PORT overrides; the SCM worker does not inherit
        // the launching terminal's environment or working directory.
        out.extend([
            "--root".into(),
            root.to_string_lossy().into_owned(),
            "--host".into(),
            host.into(),
            "--port".into(),
            port.to_string(),
        ]);
        out
    }

    /// CommandLineToArgvW/Rust CRT quoting for SCM/WinMNG command lines only.
    /// Never use this for msiexec's custom command-line/property parser.
    pub fn quote(value: &str) -> String {
        let mut out = String::from("\"");
        let mut slashes = 0;
        for ch in value.chars() {
            if ch == '\\' {
                slashes += 1;
                continue;
            }
            if ch == '"' {
                out.push_str(&"\\".repeat(slashes * 2 + 1));
            } else {
                out.push_str(&"\\".repeat(slashes));
            }
            slashes = 0;
            out.push(ch);
        }
        out.push_str(&"\\".repeat(slashes * 2));
        out.push('"');
        out
    }
}

#[cfg(windows)]
mod native {
    use super::contract::*;
    use serde::{Deserialize, Serialize};
    use std::{
        ffi::{OsStr, OsString, c_void},
        fs,
        io::{self, Read},
        mem::{size_of, zeroed},
        os::windows::{
            ffi::{OsStrExt, OsStringExt},
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
            process::CommandExt,
        },
        path::{Path, PathBuf},
        process::{Command, Stdio},
        ptr::{null, null_mut},
        sync::OnceLock,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Foundation::*,
        Security::{Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW, *},
        Storage::FileSystem::{CreateDirectoryW, DELETE},
        System::{
            ApplicationInstallationAndServicing::*,
            Diagnostics::ToolHelp::*,
            Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock},
            Registry::*,
            Services::*,
            StationsAndDesktops::*,
            SystemInformation::GetSystemDirectoryW,
            Threading::*,
        },
        UI::Shell::CommandLineToArgvW,
    };

    const MAX_PLAN: u64 = 64 * 1024;
    const MAX_CONTEXT: usize = 16 * 1024;
    static CONTEXT: OnceLock<String> = OnceLock::new();
    static STOP_EVENT: OnceLock<OwnedHandle> = OnceLock::new();
    static WORKER: OnceLock<(PathBuf, Plan)> = OnceLock::new();
    static RESTART_READY: OnceLock<Option<OsString>> = OnceLock::new();
    static SYSTEM_OWNER_PID: OnceLock<Option<u32>> = OnceLock::new();

    // Consume one-shot process handoffs before Tokio/SCM starts any threads.
    // The system launcher variable is also consumed by windows_agent; capture
    // just its PID here and verify its process identity/ancestry below.
    pub fn prepare_process_environment() {
        RESTART_READY.get_or_init(|| {
            let ready = std::env::var_os(READY_ENV);
            unsafe { std::env::remove_var(READY_ENV) };
            ready
        });
        SYSTEM_OWNER_PID.get_or_init(|| {
            std::env::var("WINMNG_SYSTEM_PARENT_CONSOLE")
                .ok()
                .and_then(|pid| pid.parse().ok())
        });
    }
    pub fn is_console_restart() -> bool {
        RESTART_READY.get().is_some_and(Option::is_some)
    }

    #[derive(Deserialize, Serialize)]
    struct Plan {
        service_name: String,
        ready_event: String,
        launcher: Context,
        source: Option<Context>,
        previous: Option<Installed>,
        fresh_root: Option<PathBuf>,
        console_root: PathBuf,
        log: PathBuf,
        export_log: Option<PathBuf>,
    }

    #[derive(Deserialize, Serialize)]
    struct Status {
        state: String,
        msi_exit_code: Option<i32>,
        reboot_required: bool,
        error: Option<String>,
    }
    impl Status {
        fn new(state: &str, code: Option<i32>, error: Option<String>) -> Self {
            Self {
                state: state.into(),
                msi_exit_code: code,
                reboot_required: code.is_some_and(|code| matches!(code, 1641 | 3010)),
                error,
            }
        }
    }

    fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
        value.as_ref().encode_wide().chain([0]).collect()
    }
    fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            // This function is called only with newly-owned kernel handles.
            Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
        }
    }
    fn check(ok: BOOL) -> io::Result<()> {
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    fn win32(code: u32) -> io::Result<()> {
        if code == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(code as i32))
        }
    }
    fn invalid(message: impl Into<String>) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidInput, message.into())
    }

    struct Descriptor(PSECURITY_DESCRIPTOR);
    impl Descriptor {
        fn new(sddl: &str) -> io::Result<Self> {
            let mut descriptor = null_mut();
            check(unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide(sddl).as_ptr(),
                    1,
                    &mut descriptor,
                    null_mut(),
                )
            })?;
            Ok(Self(descriptor))
        }
        fn attributes(&self) -> SECURITY_ATTRIBUTES {
            SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: self.0,
                bInheritHandle: 0,
            }
        }
    }
    impl Drop for Descriptor {
        fn drop(&mut self) {
            unsafe { LocalFree(self.0) };
        }
    }
    fn private_event(name: &str) -> io::Result<OwnedHandle> {
        let descriptor = Descriptor::new("D:P(A;;GA;;;SY)(A;;GA;;;BA)")?;
        let event =
            owned(unsafe { CreateEventW(&descriptor.attributes(), 1, 0, wide(name).as_ptr()) })?;
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Update event already exists",
            ));
        }
        Ok(event)
    }
    fn private_directory() -> io::Result<PathBuf> {
        let base =
            std::env::var_os("ProgramData").ok_or_else(|| invalid("ProgramData is not set"))?;
        let base = fs::canonicalize(base)?;
        let path = plain_path(&base.join(format!("WinMNG-update-{}", crate::random_id())))?;
        let descriptor = Descriptor::new("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")?;
        check(unsafe { CreateDirectoryW(wide(&path).as_ptr(), &descriptor.attributes()) })?;
        Ok(path)
    }
    fn plain_path(path: &Path) -> io::Result<PathBuf> {
        let input = path
            .to_str()
            .ok_or_else(|| invalid("Installer paths must be valid Unicode"))?;
        if input.chars().any(|ch| ch.is_control() || ch == '"') {
            return Err(invalid(
                "Installer paths must not contain control characters or double quotes",
            ));
        }
        let path = if path.exists() {
            fs::canonicalize(path)?
        } else {
            std::path::absolute(path)?
        };
        let text = path
            .to_str()
            .ok_or_else(|| invalid("Installer paths must be valid Unicode"))?;
        let text = text.strip_prefix(r"\\?\").unwrap_or(text);
        // Keep MSI property/Win32 path interpretation unambiguous. A verbatim
        // path with trailing spaces/dots must not resolve to a different file.
        msi_path(Path::new(text))?;
        let ordinary = PathBuf::from(text);
        if path.exists() && fs::canonicalize(&ordinary)? != path {
            return Err(invalid(
                "Path cannot be represented safely for Windows Installer",
            ));
        }
        Ok(ordinary)
    }
    fn same_path(a: &Path, b: &Path) -> io::Result<bool> {
        Ok(plain_path(a)?
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
            == plain_path(b)?
                .to_string_lossy()
                .trim_end_matches(['\\', '/'])
                .to_lowercase())
    }

    struct Service(SC_HANDLE);
    impl Service {
        fn from(handle: SC_HANDLE) -> io::Result<Self> {
            if handle.is_null() {
                Err(io::Error::last_os_error())
            } else {
                Ok(Self(handle))
            }
        }
        fn manager(access: u32) -> io::Result<Self> {
            Self::from(unsafe { OpenSCManagerW(null(), null(), access) })
        }
        fn open(manager: &Self, name: &str, access: u32) -> io::Result<Self> {
            Self::from(unsafe { OpenServiceW(manager.0, wide(name).as_ptr(), access) })
        }
        fn status(&self) -> io::Result<SERVICE_STATUS_PROCESS> {
            let mut status = unsafe { zeroed() };
            let mut bytes = 0;
            check(unsafe {
                QueryServiceStatusEx(
                    self.0,
                    SC_STATUS_PROCESS_INFO,
                    (&mut status as *mut SERVICE_STATUS_PROCESS).cast(),
                    size_of::<SERVICE_STATUS_PROCESS>() as u32,
                    &mut bytes,
                )
            })?;
            Ok(status)
        }
    }
    impl Drop for Service {
        fn drop(&mut self) {
            unsafe { CloseServiceHandle(self.0) };
        }
    }

    fn registry_string(architecture: &str, name: &str) -> io::Result<Option<String>> {
        let key = wide(format!(r"Software\WinMNG\{architecture}"));
        let mut buffer = vec![0u16; 16384];
        let mut size = (buffer.len() * 2) as u32;
        let code = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                wide(name).as_ptr(),
                RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
                null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
            return Ok(None);
        }
        win32(code)?;
        let text = String::from_utf16(&buffer[..(size as usize / 2).saturating_sub(1)])
            .map_err(|_| invalid("Invalid MSI registry string"))?;
        if text.is_empty() {
            return Err(invalid("Incomplete saved MSI installation choices"));
        }
        Ok(Some(text))
    }
    fn architecture() -> io::Result<&'static str> {
        if cfg!(target_arch = "x86_64") {
            Ok("x64")
        } else if cfg!(target_arch = "aarch64") {
            Ok("arm64")
        } else {
            Err(invalid("MSI updates support only Windows x64 and ARM64"))
        }
    }
    fn installed() -> io::Result<Option<Installed>> {
        let architecture = architecture()?;
        let other = if architecture == "x64" {
            "arm64"
        } else {
            "x64"
        };
        if registry_string(other, "InstallFolder")?.is_some() {
            return Err(invalid(
                "The other WinMNG architecture is installed; use its matching updater and MSI. Data was not changed.",
            ));
        }
        let Some(folder) = registry_string(architecture, "InstallFolder")? else {
            return Ok(None);
        };
        let required = |name| {
            registry_string(architecture, name)?
                .ok_or_else(|| invalid("Incomplete saved MSI installation choices"))
        };
        let choice = |name| match required(name)?.as_str() {
            "0" => Ok(false),
            "1" => Ok(true),
            _ => Err(invalid("Invalid saved MSI service/PATH choice")),
        };
        Ok(Some(Installed {
            install_folder: plain_path(Path::new(&folder))?,
            data_folder: plain_path(Path::new(&required("DataFolder")?))?,
            service: choice("Service")?,
            path: choice("Path")?,
        }))
    }

    fn command_line(text: &str) -> io::Result<Vec<String>> {
        let mut count = 0;
        let argv = unsafe { CommandLineToArgvW(wide(text).as_ptr(), &mut count) };
        if argv.is_null() {
            return Err(io::Error::last_os_error());
        }
        // CommandLineToArgvW owns one LocalAlloc block, including all strings.
        let result = (|| {
            let mut args = Vec::new();
            for index in 0..count as usize {
                args.push(unsafe { pointer_string(*argv.add(index)) }?);
            }
            Ok(args)
        })();
        unsafe { LocalFree(argv.cast()) };
        result
    }
    // Windows owns these null-terminated buffers (SCM/CommandLineToArgvW).
    unsafe fn pointer_string(text: *const u16) -> io::Result<String> {
        if text.is_null() {
            return Err(invalid("Missing Windows service configuration string"));
        }
        let mut length = 0;
        while length < 32768 && unsafe { *text.add(length) } != 0 {
            length += 1;
        }
        if length == 32768 {
            return Err(invalid("Windows service configuration string is too long"));
        }
        String::from_utf16(unsafe { std::slice::from_raw_parts(text, length) })
            .map_err(|_| invalid("Invalid Unicode in Windows service configuration"))
    }

    fn verify_service_configuration(
        service_type: u32,
        account: &str,
        arguments: &[String],
        expected: &Installed,
    ) -> io::Result<()> {
        if service_type != SERVICE_WIN32_OWN_PROCESS
            || !(account.eq_ignore_ascii_case("LocalSystem")
                || account.eq_ignore_ascii_case(r"NT AUTHORITY\SYSTEM"))
            || arguments.len() != 4
            || arguments[1] != "--windows-service"
            || arguments[2] != "--root"
            || !same_path(
                Path::new(&arguments[0]),
                &expected.install_folder.join("winmng.exe"),
            )?
            || !same_path(Path::new(&arguments[3]), &expected.data_folder)?
        {
            return Err(invalid(
                "The live WinMNG service does not match the saved MSI executable, LocalSystem account and DATADIR; refusing to replace a manual/modified service",
            ));
        }
        Ok(())
    }

    /// Registry choices describe an MSI installation, not ownership of any
    /// service someone later registered under the same name. Verify SCM too,
    /// before allowing the MSI's native service controls to touch it.
    fn validate_service(previous: Option<&Installed>, source: Option<&Context>) -> io::Result<u32> {
        let manager = Service::manager(SC_MANAGER_CONNECT)?;
        let service = match Service::open(
            &manager,
            "WinMNG",
            SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS,
        ) {
            Ok(service) => service,
            Err(error) if error.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) => {
                if source.is_some_and(|source| source.service) {
                    return Err(invalid("The originating WinMNG service no longer exists"));
                }
                return Ok(0);
            }
            Err(error) => return Err(error),
        };
        let expected = previous
            .filter(|previous| previous.service)
            .ok_or_else(|| {
                invalid("An unmanaged WinMNG service exists; use its original installation method")
            })?;
        let mut bytes = 0;
        unsafe { QueryServiceConfigW(service.0, null_mut(), 0, &mut bytes) };
        if unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER
            || bytes as usize > 64 * 1024
            || bytes < size_of::<QUERY_SERVICE_CONFIGW>() as u32
        {
            return Err(io::Error::last_os_error());
        }
        // QUERY_SERVICE_CONFIGW and its strings share one aligned buffer.
        let mut buffer = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
        let config = buffer.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
        check(unsafe { QueryServiceConfigW(service.0, config, bytes, &mut bytes) })?;
        let config = unsafe { &*config };
        let account = unsafe { pointer_string(config.lpServiceStartName) }?;
        let arguments = command_line(&unsafe { pointer_string(config.lpBinaryPathName) }?)?;
        verify_service_configuration(config.dwServiceType, &account, &arguments, expected)?;
        let pid = service.status()?.dwProcessId;
        if pid != 0 {
            let process = owned(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })?;
            if !same_path(
                &image(process.as_raw_handle())?,
                &expected.install_folder.join("winmng.exe"),
            )? {
                return Err(invalid(
                    "The WinMNG service is running a different executable",
                ));
            }
        }
        if let Some(source) = source.filter(|source| source.service)
            && (source.pid != pid || !same_path(&source.root, &expected.data_folder)?)
        {
            return Err(invalid(
                "The originating shell is not owned by the registered MSI service",
            ));
        }
        Ok(pid)
    }

    struct Msi(MSIHANDLE);
    impl Drop for Msi {
        fn drop(&mut self) {
            unsafe { MsiCloseHandle(self.0) };
        }
    }
    fn msi_property(database: &Msi, name: &str) -> io::Result<String> {
        let mut view = 0;
        let query = wide(format!(
            "SELECT `Value` FROM `Property` WHERE `Property`='{name}'"
        ));
        win32(unsafe { MsiDatabaseOpenViewW(database.0, query.as_ptr(), &mut view) })?;
        let view = Msi(view);
        win32(unsafe { MsiViewExecute(view.0, 0) })?;
        let mut record = 0;
        win32(unsafe { MsiViewFetch(view.0, &mut record) })?;
        let record = Msi(record);
        let mut buffer = vec![0u16; 4096];
        let mut length = buffer.len() as u32;
        win32(unsafe { MsiRecordGetStringW(record.0, 1, buffer.as_mut_ptr(), &mut length) })?;
        String::from_utf16(&buffer[..length as usize]).map_err(|_| invalid("Invalid MSI property"))
    }
    fn validate_msi(path: &Path) -> io::Result<()> {
        if !path.is_file()
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("msi"))
        {
            return Err(invalid(
                "--install-msi requires an existing local .msi file",
            ));
        }
        let mut database = 0;
        win32(unsafe { MsiOpenDatabaseW(wide(path).as_ptr(), null(), &mut database) })?;
        let database = Msi(database);
        if !msi_property(&database, "UpgradeCode")?.eq_ignore_ascii_case(UPGRADE_CODE)
            || msi_property(&database, "ProductName")? != "WinMNG"
        {
            return Err(invalid("The package is not a WinMNG MSI"));
        }
        let mut summary = 0;
        win32(unsafe { MsiGetSummaryInformationW(database.0, null(), 0, &mut summary) })?;
        let summary = Msi(summary);
        let mut buffer = [0u16; 256];
        let mut length = buffer.len() as u32;
        let mut kind = 0;
        win32(unsafe {
            MsiSummaryInfoGetPropertyW(
                summary.0,
                7,
                &mut kind,
                null_mut(),
                null_mut(),
                buffer.as_mut_ptr(),
                &mut length,
            )
        })?;
        let template = String::from_utf16_lossy(&buffer[..length as usize]);
        if !template
            .split(';')
            .next()
            .unwrap_or_default()
            .eq_ignore_ascii_case(architecture()?)
        {
            return Err(invalid(
                "MSI architecture does not match this WinMNG executable",
            ));
        }
        Ok(())
    }

    fn created(process: HANDLE) -> io::Result<u64> {
        let (mut creation, mut exit, mut kernel, mut user): (
            FILETIME,
            FILETIME,
            FILETIME,
            FILETIME,
        ) = unsafe { zeroed() };
        check(unsafe {
            GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user)
        })?;
        Ok((u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
    }
    fn image(process: HANDLE) -> io::Result<PathBuf> {
        let mut buffer = vec![0u16; 32768];
        let mut size = buffer.len() as u32;
        check(unsafe { QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut size) })?;
        plain_path(Path::new(&OsString::from_wide(&buffer[..size as usize])))
    }
    fn open_verified(pid: u32, creation: u64, executable: &Path) -> io::Result<OwnedHandle> {
        let process = owned(unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        })?;
        if created(process.as_raw_handle())? != creation
            || !same_path(&image(process.as_raw_handle())?, executable)?
        {
            return Err(invalid(
                "The originating WinMNG process changed; refusing to stop or restart another process",
            ));
        }
        Ok(process)
    }
    fn verified_process(context: &Context) -> io::Result<OwnedHandle> {
        open_verified(context.pid, context.created, &context.executable)
    }
    fn parent_pid(pid: u32) -> io::Result<u32> {
        let snapshot = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })?;
        let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut found = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
        while found != 0 {
            if entry.th32ProcessID == pid {
                return Ok(entry.th32ParentProcessID);
            }
            found = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
        }
        Err(invalid(
            "The originating WinMNG process is no longer in the process snapshot",
        ))
    }
    fn current_owner() -> io::Result<Option<Owner>> {
        let Some(pid) = SYSTEM_OWNER_PID.get().copied().flatten() else {
            return Ok(None);
        };
        if parent_pid(std::process::id())? != pid {
            return Err(invalid(
                "LocalSystem launcher does not match the actual process parent",
            ));
        }
        let process = owned(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })?;
        let executable = image(process.as_raw_handle())?;
        let creation = created(process.as_raw_handle())?;
        if !same_path(&executable, &std::env::current_exe()?)?
            || creation >= created(unsafe { GetCurrentProcess() })?
        {
            return Err(invalid("LocalSystem launcher identity changed"));
        }
        Ok(Some(Owner {
            pid,
            created: creation,
            executable,
        }))
    }
    fn object_name(handle: HANDLE) -> io::Result<String> {
        let mut buffer = [0u16; 1024];
        let mut bytes = 0;
        check(unsafe {
            GetUserObjectInformationW(
                handle,
                UOI_NAME,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 2) as u32,
                &mut bytes,
            )
        })?;
        let length = (bytes as usize / 2).saturating_sub(1);
        String::from_utf16(&buffer[..length]).map_err(|_| invalid("Invalid Windows desktop name"))
    }
    fn current_desktop() -> io::Result<String> {
        let station = object_name(unsafe { GetProcessWindowStation() })?;
        let desktop = object_name(unsafe { GetThreadDesktop(GetCurrentThreadId()) })?;
        Ok(format!(r"{station}\{desktop}"))
    }
    fn current_context(
        root: &Path,
        args: Vec<String>,
        service: bool,
        stop_event: String,
    ) -> io::Result<Context> {
        Ok(Context {
            pid: std::process::id(),
            created: created(unsafe { GetCurrentProcess() })?,
            executable: plain_path(&std::env::current_exe()?)?,
            root: plain_path(root)?,
            cwd: plain_path(&std::env::current_dir()?)?,
            args,
            environment: ["WINMNG_RELAY_TOKEN", "WINMNG_RELAY_CA_CERT"]
                .into_iter()
                .filter_map(|name| std::env::var(name).ok().map(|value| (name.into(), value)))
                .collect(),
            service,
            stop_event,
            desktop: current_desktop()?,
            owner: current_owner()?,
        })
    }
    pub fn initialize_context(root: &Path, host: &str, port: u16, service: bool) -> io::Result<()> {
        let name = if service {
            String::new()
        } else {
            format!(r"Global\WinMNG-update-stop-{}", crate::random_id())
        };
        if !service {
            // An ordinary non-admin server still runs normally; only elevated
            // managers can expose an administrator/SYSTEM update handoff.
            if !crate::windows_agent::service_identity().is_admin {
                return Ok(());
            }
            let event = private_event(&name)?;
            let _ = STOP_EVENT.set(event);
        }
        let args = restart_arguments(std::env::args().skip(1), root, host, port);
        let context = current_context(root, args, service, name)?;
        let text = serde_json::to_string(&context).map_err(io::Error::other)?;
        if text.len() > MAX_CONTEXT {
            return Err(invalid("WinMNG update handoff exceeds 16 KiB"));
        }
        let _ = CONTEXT.set(text);
        if let Some(name) = RESTART_READY.get().and_then(Option::as_ref) {
            if !name
                .to_string_lossy()
                .starts_with(r"Global\WinMNG-update-restart-")
            {
                return Err(invalid("Invalid MSI console restart readiness handoff"));
            }
            let event = owned(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, wide(name).as_ptr()) })?;
            check(unsafe { SetEvent(event.as_raw_handle()) })?;
        }
        Ok(())
    }
    pub fn shell_context() -> Option<&'static str> {
        CONTEXT.get().map(String::as_str)
    }
    pub fn stop_requested() -> bool {
        STOP_EVENT.get().is_some_and(|event| unsafe {
            WaitForSingleObject(event.as_raw_handle(), 0) == WAIT_OBJECT_0
        })
    }

    fn write_status(directory: &Path, status: &Status) -> io::Result<()> {
        fs::write(
            directory.join("status.tmp"),
            serde_json::to_vec(status).map_err(io::Error::other)?,
        )?;
        // A Windows reader may omit FILE_SHARE_DELETE. Keep the previous JSON
        // intact, retry transient sharing violations, and never truncate the
        // published file in-place (pollers must see complete JSON or old JSON).
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match fs::rename(directory.join("status.tmp"), directory.join("status.json")) {
                Ok(()) => return Ok(()),
                Err(error)
                    if matches!(error.raw_os_error(), Some(code) if code == ERROR_SHARING_VIOLATION as i32 || code == ERROR_ACCESS_DENIED as i32)
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(50))
                }
                Err(error) => return Err(error),
            }
        }
    }
    fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<T> {
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(MAX_PLAN + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_PLAN {
            return Err(invalid("MSI worker state exceeds 64 KiB"));
        }
        serde_json::from_slice(&bytes).map_err(io::Error::other)
    }
    fn source_context() -> io::Result<Option<Context>> {
        let Some(text) = std::env::var_os(CONTEXT_ENV) else {
            return Ok(None);
        };
        let text = text
            .to_str()
            .ok_or_else(|| invalid("Invalid WinMNG shell update context"))?;
        if text.len() > MAX_CONTEXT {
            return Err(invalid("WinMNG shell update context exceeds 16 KiB"));
        }
        let context: Context = serde_json::from_str(text)
            .map_err(|_| invalid("Invalid WinMNG shell update context"))?;
        let _ = verified_process(&context)?;
        if !context.service
            && !context
                .stop_event
                .starts_with(r"Global\WinMNG-update-stop-")
        {
            return Err(invalid(
                "The originating console has no safe update-stop handoff",
            ));
        }
        Ok(Some(context))
    }

    pub fn launch(msi: &Path, root: Option<&Path>, log: Option<&Path>) -> io::Result<()> {
        if !crate::windows_agent::service_identity().is_admin {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "--install-msi requires an already elevated Command Prompt or WinMNG administrator/LocalSystem shell; no UAC prompt is opened",
            ));
        }
        let msi = plain_path(msi)?;
        validate_msi(&msi)?;
        let previous = installed()?;
        let source = source_context()?;
        let explicit = root.map(plain_path).transpose()?;
        let selected = selected_root(explicit, source.as_ref(), previous.as_ref(), same_path)?
            .map(|root| plain_path(&root))
            .transpose()?;
        if source.as_ref().is_some_and(|context| context.service)
            && !previous.as_ref().is_some_and(|previous| previous.service)
        {
            return Err(invalid(
                "The originating service is not the registered MSI service; refusing to replace a manual service installation",
            ));
        }
        let manager = Service::manager(SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE)?;
        validate_service(previous.as_ref(), source.as_ref())?;
        let fresh_root = if previous.is_none() {
            selected.clone()
        } else {
            None
        };
        let console_root = match selected {
            Some(root) => root,
            None if previous.as_ref().is_some_and(|previous| previous.service) => {
                previous.as_ref().unwrap().data_folder.clone()
            }
            None if previous.is_none() => plain_path(
                &PathBuf::from(
                    std::env::var_os("ProgramData")
                        .ok_or_else(|| invalid("ProgramData is not set"))?,
                )
                .join("WinMNG"),
            )?,
            None => plain_path(
                &crate::home_dir()
                    .map_err(|error| invalid(error.to_string()))?
                    .join(".winmng"),
            )?,
        };
        let custom_log = match log {
            Some(log) => {
                let log = plain_path(log)?;
                if !log.parent().is_some_and(Path::is_dir) || log.exists() {
                    return Err(invalid(
                        "--msi-log requires a new file in an existing directory (existing files are never overwritten)",
                    ));
                }
                let log = plain_path(log.parent().unwrap())?.join(
                    log.file_name()
                        .ok_or_else(|| invalid("Invalid --msi-log filename"))?,
                );
                // Do not let a diagnostic path overwrite retained app data.
                for root in std::iter::once(&console_root)
                    .chain(
                        previous
                            .as_ref()
                            .map(|p| &p.data_folder)
                            .into_iter()
                            .chain(source.as_ref().map(|s| &s.root)),
                    )
                    .chain(previous.as_ref().map(|p| &p.install_folder))
                {
                    if same_path(&log, root)? {
                        return Err(invalid(
                            "--msi-log must not name a WinMNG data or installation directory",
                        ));
                    }
                    let root = format!(
                        "{}\\",
                        plain_path(root)?
                            .to_string_lossy()
                            .trim_end_matches(['\\', '/'])
                            .to_lowercase()
                    );
                    if log.to_string_lossy().to_lowercase().starts_with(&root) {
                        return Err(invalid(
                            "--msi-log must be outside the WinMNG data and installation directories",
                        ));
                    }
                }
                Some(log)
            }
            None => None,
        };
        let directory = private_directory()?;
        // msiexec writes only inside the protected staging directory. An
        // optional caller-selected log is exported with CREATE_NEW afterwards,
        // so a file/symlink placed there during installation cannot be clobbered
        // by a privileged MSI logger.
        let log = directory.join("msi.log");
        // Reject unrepresentable/oversized MSI command lines before staging a
        // worker or stopping any source process. Rechecked at execution time.
        msi_arguments(
            &system_executable("msiexec.exe")?,
            &directory.join("package.msi"),
            &log,
            fresh_root.as_deref(),
        )?;
        let name = format!("WinMNGUpdate-{}", crate::random_id());
        let ready_name = format!(r"Global\WinMNG-update-ready-{}", crate::random_id());
        let ready = private_event(&ready_name)?;
        let launcher = current_context(&console_root, Vec::new(), false, String::new())?;
        let plan = Plan {
            service_name: name.clone(),
            ready_event: ready_name,
            launcher,
            source,
            previous,
            fresh_root,
            console_root,
            log,
            export_log: custom_log,
        };
        // Stage outside INSTALLFOLDER: neither the running worker image nor the
        // MSI source can disappear when the old product/service is removed.
        fs::copy(std::env::current_exe()?, directory.join("worker.exe"))?;
        fs::copy(&msi, directory.join("package.msi"))?;
        validate_msi(&directory.join("package.msi"))?;
        let bytes = serde_json::to_vec(&plan).map_err(io::Error::other)?;
        if bytes.len() as u64 > MAX_PLAN {
            return Err(invalid("MSI worker plan exceeds 64 KiB"));
        }
        fs::write(directory.join("plan.json"), bytes)?;
        write_status(&directory, &Status::new("queued", None, None))?;
        let command = wide(format!(
            "{} --install-msi-worker {}",
            quote(
                directory
                    .join("worker.exe")
                    .to_str()
                    .ok_or_else(|| invalid("Invalid worker path"))?
            ),
            quote(
                directory
                    .to_str()
                    .ok_or_else(|| invalid("Invalid staging path"))?
            )
        ));
        let service = Service::from(unsafe {
            CreateServiceW(
                manager.0,
                wide(&name).as_ptr(),
                wide("WinMNG temporary MSI worker").as_ptr(),
                SERVICE_START | SERVICE_QUERY_STATUS | DELETE,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_DEMAND_START,
                SERVICE_ERROR_NORMAL,
                command.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
            )
        })?;
        if let Err(error) = check(unsafe { StartServiceW(service.0, 0, null()) }) {
            let _ = unsafe { DeleteService(service.0) };
            return Err(error);
        }
        // The worker opens and deletes its own service before acknowledging.
        // Do not mark it deleted here first: OpenServiceW would then reject the
        // worker's cleanup handle. This handle remains valid for status queries.
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if unsafe { WaitForSingleObject(ready.as_raw_handle(), 100) } == WAIT_OBJECT_0 {
                break;
            }
            if service.status()?.dwCurrentState == SERVICE_STOPPED || Instant::now() >= deadline {
                let _ = unsafe { DeleteService(service.0) };
                let status = read_json::<Status>(&directory.join("status.json"))?;
                return Err(io::Error::other(format!(
                    "MSI worker did not accept the handoff: {}. Status: {}",
                    status.error.as_deref().unwrap_or("startup timeout"),
                    directory.join("status.json").display()
                )));
            }
        }
        println!("MSI update queued; this command does not wait for installation.");
        println!("Status: {}", directory.join("status.json").display());
        println!("MSI log: {}", plan.log.display());
        if let Some(path) = &plan.export_log {
            println!("MSI log copy after completion: {}", path.display());
        }
        Ok(())
    }

    struct MutexGuard(OwnedHandle);
    impl Drop for MutexGuard {
        fn drop(&mut self) {
            unsafe { ReleaseMutex(self.0.as_raw_handle()) };
        }
    }
    fn update_lock() -> io::Result<MutexGuard> {
        let descriptor = Descriptor::new("D:P(A;;GA;;;SY)(A;;GA;;;BA)")?;
        let mutex = owned(unsafe {
            CreateMutexW(
                &descriptor.attributes(),
                0,
                wide(r"Global\WinMNG-MSI-Update").as_ptr(),
            )
        })?;
        match unsafe { WaitForSingleObject(mutex.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(MutexGuard(mutex)),
            _ => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Another WinMNG MSI update is already running",
            )),
        }
    }
    fn duplicate_primary(process: &OwnedHandle) -> io::Result<OwnedHandle> {
        let mut token = null_mut();
        check(unsafe {
            OpenProcessToken(
                process.as_raw_handle(),
                TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY,
                &mut token,
            )
        })?;
        let token = owned(token)?;
        let mut duplicate = null_mut();
        check(unsafe {
            DuplicateTokenEx(
                token.as_raw_handle(),
                TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY,
                null(),
                SecurityImpersonation,
                TokenPrimary,
                &mut duplicate,
            )
        })?;
        owned(duplicate)
    }
    fn check_unhandled_consoles(plan: &Plan, service_pid: u32) -> io::Result<Vec<OwnedHandle>> {
        let Some(previous) = &plan.previous else {
            return Ok(Vec::new());
        };
        let mut console_agents = Vec::new();
        let mut system = sysinfo::System::new();
        system.refresh_processes_specifics(
            sysinfo::ProcessesToUpdate::All,
            true,
            sysinfo::ProcessRefreshKind::nothing()
                .with_exe(sysinfo::UpdateKind::Always)
                .with_cmd(sysinfo::UpdateKind::Always)
                .without_tasks(),
        );
        let executable = previous.install_folder.join("winmng.exe");
        for (pid, process) in system.processes() {
            let pid = pid.as_u32();
            if pid == plan.launcher.pid
                || pid == service_pid
                || plan.source.as_ref().is_some_and(|source| source.pid == pid)
                || plan
                    .source
                    .as_ref()
                    .and_then(|source| source.owner.as_ref())
                    .is_some_and(|owner| owner.pid == pid)
            {
                continue;
            }
            let Some(process_image) = process.exe() else {
                continue;
            };
            if !process_image
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("winmng.exe"))
            {
                continue;
            }
            if !same_path(process_image, &executable)? {
                continue;
            }
            let agent_owner = process.cmd().windows(2).find_map(|pair| {
                (pair[0] == "--agent-parent-pid")
                    .then(|| pair[1].to_str()?.parse::<u32>().ok())
                    .flatten()
            });
            let source_agent = plan
                .source
                .as_ref()
                .is_some_and(|source| agent_owner == Some(source.pid));
            let service_agent = service_pid != 0 && agent_owner == Some(service_pid);
            let agent_mode = process.cmd().windows(2).any(|pair| {
                pair[0] == "--agent-session"
                    && pair[1]
                        .to_str()
                        .is_some_and(|value| value.parse::<u32>().is_ok())
            }) && process
                .cmd()
                .windows(2)
                .any(|pair| pair[0] == "--agent-token")
                && process
                    .cmd()
                    .windows(2)
                    .any(|pair| pair[0] == "--agent-port");
            if !(agent_mode && (source_agent || service_agent)) {
                return Err(invalid(format!(
                    "Console WinMNG PID {pid} has no update handoff. Stop that console first, or run this command in its updated WinMNG shell. No process was killed."
                )));
            }
            if source_agent && plan.source.as_ref().is_some_and(|source| !source.service) {
                // Keep a handle to this particular console-owned agent. The
                // manager shuts it down; the updater only waits, never kills.
                let process = owned(unsafe {
                    OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                        0,
                        pid,
                    )
                })?;
                let source = plan.source.as_ref().unwrap();
                if created(process.as_raw_handle())? < source.created
                    || !same_path(&image(process.as_raw_handle())?, &executable)?
                {
                    return Err(invalid(
                        "Console-owned agent identity changed during handoff",
                    ));
                }
                console_agents.push(process);
            }
        }
        Ok(console_agents)
    }

    struct Prepared {
        _lock: MutexGuard,
        launcher: OwnedHandle,
        source: Option<OwnedHandle>,
        token: Option<OwnedHandle>,
        source_owner: Option<OwnedHandle>,
        source_agents: Vec<OwnedHandle>,
    }
    fn prepare(plan: &Plan) -> io::Result<Prepared> {
        let lock = update_lock()?;
        if installed()? != plan.previous {
            return Err(invalid(
                "MSI installation choices changed while the update was queued; retry with the current state",
            ));
        }
        let launcher = verified_process(&plan.launcher)?;
        let source = plan.source.as_ref().map(verified_process).transpose()?;
        let source_owner = plan
            .source
            .as_ref()
            .and_then(|source| source.owner.as_ref())
            .map(|owner| {
                let source = plan.source.as_ref().unwrap();
                if parent_pid(source.pid)? != owner.pid
                    || owner.created >= source.created
                    || !same_path(&owner.executable, &source.executable)?
                {
                    return Err(invalid(
                        "The originating console's LocalSystem launcher changed",
                    ));
                }
                open_verified(owner.pid, owner.created, &owner.executable)
            })
            .transpose()?;
        let service_pid = validate_service(plan.previous.as_ref(), plan.source.as_ref())?;
        let source_agents = check_unhandled_consoles(plan, service_pid)?;
        let service = plan
            .previous
            .as_ref()
            .is_none_or(|previous| previous.service);
        let token = if service {
            None
        } else {
            Some(duplicate_primary(source.as_ref().unwrap_or(&launcher))?)
        };
        Ok(Prepared {
            _lock: lock,
            launcher,
            source,
            token,
            source_owner,
            source_agents,
        })
    }

    fn stop_source(plan: &Plan, prepared: &Prepared) -> io::Result<()> {
        if let (Some(context), Some(process)) = (&plan.source, &prepared.source)
            && !context.service
        {
            let event = owned(unsafe {
                OpenEventW(EVENT_MODIFY_STATE, 0, wide(&context.stop_event).as_ptr())
            })?;
            check(unsafe { SetEvent(event.as_raw_handle()) })?;
            if unsafe { WaitForSingleObject(process.as_raw_handle(), 30_000) } != WAIT_OBJECT_0 {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Originating console did not stop cleanly; MSI was not started",
                ));
            }
            for dependent in prepared.source_owner.iter().chain(&prepared.source_agents) {
                if unsafe { WaitForSingleObject(dependent.as_raw_handle(), 10_000) }
                    != WAIT_OBJECT_0
                {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "The console's verified launcher/agent did not exit; MSI was not started",
                    ));
                }
            }
        }
        Ok(())
    }
    fn system_executable(name: &str) -> io::Result<PathBuf> {
        let mut buffer = [0u16; 32768];
        let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
        if length == 0 || length as usize >= buffer.len() {
            return Err(io::Error::last_os_error());
        }
        Ok(PathBuf::from(OsString::from_wide(&buffer[..length as usize])).join(name))
    }
    fn msi_command(
        executable: &Path,
        msi: &Path,
        log: &Path,
        fresh_root: Option<&Path>,
    ) -> io::Result<Command> {
        let arguments = msi_arguments(executable, msi, log, fresh_root)?;
        let mut command = Command::new(executable);
        // One raw tail: passing this through arg/args would escape the literal
        // MSI quotes, including the empty password, using the wrong grammar.
        command.raw_arg(arguments);
        Ok(command)
    }
    fn run_msi(directory: &Path, plan: &Plan) -> io::Result<i32> {
        validate_msi(&directory.join("package.msi"))?;
        let status = msi_command(
            &system_executable("msiexec.exe")?,
            &directory.join("package.msi"),
            &plan.log,
            plan.fresh_root.as_deref(),
        )?
        .current_dir(directory)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;
        status
            .code()
            .ok_or_else(|| io::Error::other("Windows Installer exited without a status code"))
    }
    fn start_service() -> io::Result<()> {
        let manager = Service::manager(SC_MANAGER_CONNECT)?;
        let service = Service::open(&manager, "WinMNG", SERVICE_START | SERVICE_QUERY_STATUS)?;
        let deadline = Instant::now() + Duration::from_secs(45);
        loop {
            let state = service.status()?.dwCurrentState;
            if state == SERVICE_RUNNING {
                return Ok(());
            }
            if state == SERVICE_STOPPED {
                let result = check(unsafe { StartServiceW(service.0, 0, null()) });
                if let Err(error) = result
                    && error.raw_os_error() != Some(ERROR_SERVICE_ALREADY_RUNNING as i32)
                {
                    return Err(error);
                }
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "WinMNG service did not become ready after installation",
                ));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    struct Environment(*mut c_void);
    impl Drop for Environment {
        fn drop(&mut self) {
            unsafe { DestroyEnvironmentBlock(self.0) };
        }
    }
    fn restart_console(plan: &Plan, prepared: &Prepared, executable: &Path) -> io::Result<()> {
        let token = prepared
            .token
            .as_ref()
            .ok_or_else(|| invalid("No console restart token"))?;
        let event_name = format!(r"Global\WinMNG-update-restart-{}", crate::random_id());
        let ready = private_event(&event_name)?;
        let context = plan.source.as_ref().unwrap_or(&plan.launcher);
        let args = if context.args.is_empty() {
            vec![
                "--root".into(),
                plan.console_root.to_string_lossy().into_owned(),
            ]
        } else {
            context.args.clone()
        };
        let command = std::iter::once(executable.to_string_lossy().into_owned())
            .chain(args)
            .map(|arg| quote(&arg))
            .collect::<Vec<_>>()
            .join(" ");
        let mut command = wide(command);
        let mut environment = null_mut();
        check(unsafe { CreateEnvironmentBlock(&mut environment, token.as_raw_handle(), 0) })?;
        let environment = Environment(environment);
        // Retain the token's normal per-user environment, then overlay only
        // the documented relay overrides and our private readiness event.
        let mut entries = std::collections::BTreeMap::<String, Vec<u16>>::new();
        let start = environment.0.cast::<u16>();
        let mut offset = 0;
        while unsafe { *start.add(offset) } != 0 {
            let begin = offset;
            while unsafe { *start.add(offset) } != 0 {
                offset += 1;
            }
            let entry = unsafe { std::slice::from_raw_parts(start.add(begin), offset - begin) };
            let text = String::from_utf16_lossy(entry);
            if let Some((key, _)) = text.split_once('=') {
                entries.insert(key.to_uppercase(), entry.to_vec());
            }
            offset += 1;
        }
        for (name, value) in context
            .environment
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .chain([(READY_ENV, event_name.as_str())])
        {
            if !matches!(
                name,
                "WINMNG_RELAY_TOKEN" | "WINMNG_RELAY_CA_CERT" | READY_ENV
            ) || value.contains('\0')
            {
                return Err(invalid("Invalid console restart environment"));
            }
            entries.insert(
                name.into(),
                format!("{name}={value}").encode_utf16().collect(),
            );
        }
        let block: Vec<u16> = entries
            .into_values()
            .flat_map(|entry| entry.into_iter().chain([0]))
            .chain([0])
            .collect();
        let mut startup: STARTUPINFOW = unsafe { zeroed() };
        startup.cb = size_of::<STARTUPINFOW>() as u32;
        if context.desktop.contains('\0') || context.desktop.split('\\').count() != 2 {
            return Err(invalid("Invalid originating console desktop"));
        }
        let mut desktop = wide(&context.desktop);
        startup.lpDesktop = desktop.as_mut_ptr();
        let mut process: PROCESS_INFORMATION = unsafe { zeroed() };
        check(unsafe {
            CreateProcessAsUserW(
                token.as_raw_handle(),
                wide(executable).as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                0,
                DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_UNICODE_ENVIRONMENT,
                block.as_ptr().cast(),
                wide(&context.cwd).as_ptr(),
                &startup,
                &mut process,
            )
        })?;
        let _process = owned(process.hProcess)?;
        let _thread = owned(process.hThread)?;
        if unsafe { WaitForSingleObject(ready.as_raw_handle(), 45_000) } != WAIT_OBJECT_0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Updated console did not report listener readiness; inspect its data-root winmng.log before retrying",
            ));
        }
        Ok(())
    }
    fn restart(plan: &Plan, prepared: &Prepared) -> io::Result<()> {
        let active = installed()?
            .ok_or_else(|| invalid("MSI did not leave a registered WinMNG installation"))?;
        if let Some(previous) = &plan.previous
            && (!same_path(&active.install_folder, &previous.install_folder)?
                || !same_path(&active.data_folder, &previous.data_folder)?
                || active.service != previous.service
                || active.path != previous.path)
        {
            return Err(invalid(
                "MSI installation choices unexpectedly changed; refusing to start with a different data root",
            ));
        }
        if active.service {
            validate_service(Some(&active), None)?;
            start_service()
        } else {
            restart_console(plan, prepared, &active.install_folder.join("winmng.exe"))
        }
    }
    fn failed_with_recovery(plan: &Plan, prepared: &Prepared, error: io::Error) -> io::Error {
        // A stop-event timeout may mean the original is still shutting down.
        // Never spawn a duplicate server while that verified process is alive.
        if prepared.source.as_ref().is_some_and(
            |process| unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } != WAIT_OBJECT_0,
        ) && plan.source.as_ref().is_some_and(|source| !source.service)
        {
            return io::Error::other(format!(
                "{error}; originating console has not exited, no duplicate was started"
            ));
        }
        match restart(plan, prepared) {
            Ok(()) => io::Error::other(format!("{error}; WinMNG restart recovery completed")),
            Err(recovery) => io::Error::other(format!("{error}; restart recovery: {recovery}")),
        }
    }

    unsafe extern "system" fn control(
        _code: u32,
        _kind: u32,
        _data: *mut c_void,
        _context: *mut c_void,
    ) -> u32 {
        // The in-flight MSI transaction is not a cancellable terminal job.
        ERROR_CALL_NOT_IMPLEMENTED
    }
    fn service_status(handle: SERVICE_STATUS_HANDLE, state: u32, failed: bool) -> io::Result<()> {
        check(unsafe {
            SetServiceStatus(
                handle,
                &SERVICE_STATUS {
                    dwServiceType: SERVICE_WIN32_OWN_PROCESS,
                    dwCurrentState: state,
                    dwControlsAccepted: 0,
                    dwWin32ExitCode: if failed {
                        ERROR_SERVICE_SPECIFIC_ERROR
                    } else {
                        0
                    },
                    dwServiceSpecificExitCode: u32::from(failed),
                    dwCheckPoint: u32::from(state == SERVICE_START_PENDING),
                    dwWaitHint: if state == SERVICE_START_PENDING {
                        20_000
                    } else {
                        0
                    },
                },
            )
        })
    }
    unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
        let Some((directory, plan)) = WORKER.get() else {
            return;
        };
        let handle = unsafe {
            RegisterServiceCtrlHandlerExW(wide(&plan.service_name).as_ptr(), Some(control), null())
        };
        if handle.is_null() {
            return;
        }
        let mut msi_code = None;
        let result = (|| -> io::Result<()> {
            service_status(handle, SERVICE_START_PENDING, false)?;
            // Self-clean even if the initiating terminal vanishes while SCM
            // starts this worker. The launcher retains only its query handle.
            let manager = Service::manager(SC_MANAGER_CONNECT)?;
            let service = Service::open(&manager, &plan.service_name, DELETE)?;
            if unsafe { DeleteService(service.0) } == 0
                && unsafe { GetLastError() } != ERROR_SERVICE_MARKED_FOR_DELETE
            {
                return Err(io::Error::last_os_error());
            }
            let prepared = prepare(plan)?;
            let ready = owned(unsafe {
                OpenEventW(EVENT_MODIFY_STATE, 0, wide(&plan.ready_event).as_ptr())
            })?;
            service_status(handle, SERVICE_RUNNING, false)?;
            check(unsafe { SetEvent(ready.as_raw_handle()) })?;
            // The CLI must finish printing its receipt and release the old
            // executable before SCM stops WinMNG and closes its web terminals.
            if unsafe { WaitForSingleObject(prepared.launcher.as_raw_handle(), 30_000) }
                != WAIT_OBJECT_0
            {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "MSI launcher did not exit; installation was not started",
                ));
            }
            std::thread::sleep(Duration::from_millis(250));
            // Failure to publish here leaves the original app untouched.
            write_status(directory, &Status::new("installing", None, None))?;
            validate_service(plan.previous.as_ref(), plan.source.as_ref())?;
            if let Err(error) = stop_source(plan, &prepared) {
                return Err(failed_with_recovery(plan, &prepared, error));
            }
            let result = run_msi(directory, plan);
            match result {
                Ok(code) => {
                    msi_code = Some(code);
                }
                Err(error) => {
                    return Err(failed_with_recovery(plan, &prepared, error));
                }
            }
            if !successful_exit(msi_code.unwrap_or(-1)) {
                return Err(failed_with_recovery(
                    plan,
                    &prepared,
                    io::Error::other(format!(
                        "Windows Installer failed with exit code {}",
                        msi_code.unwrap_or(-1)
                    )),
                ));
            }
            restart_after_publication(
                write_status(directory, &Status::new("restarting", msi_code, None)),
                || restart(plan, &prepared),
            )?;
            Ok(())
        })();
        let result = result.and_then(|()| {
            if let Some(path) = &plan.export_log {
                export_log(&plan.log, path).map_err(|error| io::Error::other(format!("Installation/restart completed, but the optional MSI log copy failed: {error}. Private log: {}", plan.log.display())))?;
            }
            Ok(())
        });
        // Failure logs are useful too; never replace the original MSI error.
        if result.is_err()
            && let Some(path) = &plan.export_log
            && !path.exists()
        {
            let _ = export_log(&plan.log, path);
        }
        let failed = result.is_err();
        let status = match result {
            Ok(()) => Status::new("completed", msi_code, None),
            Err(error) => Status::new("failed", msi_code, Some(error.to_string())),
        };
        let _ = write_status(directory, &status);
        // Never remove the caller's source MSI or any data-root file. Keep the
        // worker image/status/log for diagnosis; the running image cannot be
        // deleted safely until this service process exits.
        let _ = fs::remove_file(directory.join("package.msi"));
        let _ = fs::remove_file(directory.join("plan.json"));
        let _ = service_status(handle, SERVICE_STOPPED, failed);
    }
    fn export_log(source: &Path, destination: &Path) -> io::Result<()> {
        let mut source = fs::File::open(source)?;
        let mut destination = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(destination)?;
        io::copy(&mut source, &mut destination)?;
        destination.sync_all()
    }
    pub fn worker(directory: &Path) -> io::Result<()> {
        let directory = plain_path(directory)?;
        let plan: Plan = read_json(&directory.join("plan.json"))?;
        if !crate::windows_agent::service_identity().running_as_system
            || !plan.service_name.starts_with("WinMNGUpdate-")
            || !plan.ready_event.starts_with(r"Global\WinMNG-update-ready-")
            || !same_path(&std::env::current_exe()?, &directory.join("worker.exe"))?
        {
            return Err(invalid(
                "The internal MSI worker may only run as its temporary LocalSystem service",
            ));
        }
        let name = wide(&plan.service_name);
        WORKER
            .set((directory, plan))
            .map_err(|_| invalid("MSI worker already initialized"))?;
        let table = [
            SERVICE_TABLE_ENTRYW {
                lpServiceName: name.as_ptr().cast_mut(),
                lpServiceProc: Some(service_main),
            },
            SERVICE_TABLE_ENTRYW {
                lpServiceName: null_mut(),
                lpServiceProc: None,
            },
        ];
        check(unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) })
    }

    #[cfg(test)]
    mod tests {
        include!("windows_installer_native_tests.rs");
    }
}

#[cfg(test)]
mod tests {
    use super::contract::*;
    use std::{io, path::Path};

    const MSI_EXE: &str = r"C:\Windows\System32\msiexec.exe";
    const PACKAGE: &str = r"C:\staged\package.msi";
    const MSI_LOG: &str = r"C:\staged\msi.log";

    #[test]
    fn upgrade_raw_msi_line_clears_password_and_leaves_saved_choices_to_msi() {
        let args = msi_arguments(
            Path::new(MSI_EXE),
            Path::new("C:/Tiếng Việt & !/new package.msi"),
            Path::new("C:/diagnostics/install.log"),
            None,
        )
        .unwrap();
        assert_eq!(
            args,
            concat!(
                r#"/i "C:/Tiếng Việt & !/new package.msi" /qn /norestart "#,
                "REBOOT=ReallySuppress MSIRESTARTMANAGERCONTROL=DisableShutdown ",
                r#"WINMNG_PASSWORD="" WINMNG_RELAY_MODE=none /L*v "C:/diagnostics/install.log""#,
            )
        );
        for property in [
            "INSTALLFOLDER=",
            "DATADIR=",
            "INSTALLSERVICE=",
            "ADDTOPATH=",
            "WINMNG_RELAY=",
        ] {
            assert!(!args.contains(property), "{property}");
        }
        // These must be actual adjacent quote characters, not bare '=' or
        // backslash-escaped CRT quotes that reach MSI as a different value.
        assert_eq!(args.matches(r#"WINMNG_PASSWORD="" "#).count(), 1);
        assert!(!args.contains("WINMNG_PASSWORD= WINMNG_RELAY_MODE"));
        assert!(!args.contains(r#"WINMNG_PASSWORD=\"\""#));
    }

    #[test]
    fn fresh_root_quotes_only_msi_property_value_without_crt_escaping() {
        let args = msi_arguments(
            Path::new(MSI_EXE),
            Path::new(PACKAGE),
            Path::new(MSI_LOG),
            Some(Path::new("C:/dữ liệu & %PATH%/")),
        )
        .unwrap();
        assert!(args.ends_with(r#" DATADIR="C:/dữ liệu & %PATH%/""#));
        assert!(!args.contains(r#""DATADIR="#));
        assert!(!args.contains(r#"DATADIR=\""#));
        for setter in ["--setpass", "--add-relay", "--reset-id"] {
            assert!(!args.contains(setter));
        }
    }

    #[test]
    fn raw_msi_paths_preserve_unicode_legal_metacharacters_and_property_like_text() {
        for path in [
            r"C:\Tiếng Việt 日本語 😀 é\new package.msi",
            r"C:\ spaces & ^ %PATH% !delayed! (parens)\$(); 'single' `backtick` +,;=@[]{}",
            r"C:\data WINMNG_PASSWORD=other ADDTOPATH=1\fixture",
            "C:/forward/slashes/Unicode\u{a0}space",
            r"C:\",
        ] {
            let args = msi_arguments(
                Path::new(MSI_EXE),
                Path::new(path),
                Path::new(path),
                Some(Path::new(path)),
            )
            .unwrap();
            assert!(args.starts_with(&format!(r#"/i "{path}" /qn "#)));
            assert!(args.ends_with(&format!(r#" /L*v "{path}" DATADIR="{path}""#)));
        }
    }

    #[test]
    fn raw_msi_paths_do_not_double_backslashes_before_closing_quotes() {
        for count in 0..=8 {
            let path = format!(r"C:\dữ liệu with spaces{}", "\\".repeat(count));
            let args = msi_arguments(
                Path::new(MSI_EXE),
                Path::new(&path),
                Path::new(&path),
                Some(Path::new(&path)),
            )
            .unwrap();
            assert!(args.starts_with(&format!(r#"/i "{path}" /qn "#)));
            assert!(args.ends_with(&format!(r#" /L*v "{path}" DATADIR="{path}""#)));
            if count > 0 {
                assert_ne!(quote(&path), format!(r#""{path}""#));
            }
        }
    }

    #[test]
    fn raw_msi_builder_rejects_empty_relative_ambiguous_and_injected_paths_in_every_slot() {
        for bad in [
            "",
            " ",
            "package.msi",
            r"C:drive-relative",
            r"\root-relative",
            "/unix/path",
            r"\\server\share\data",
            r"\\?\C:\data",
            r"\\.\NUL",
            "é:/not-an-ascii-drive",
            r#"C:\data" WINMNG_PASSWORD="changed"#,
            "C:\\data\0ignored",
            "C:\\data\tmore",
            "C:\\data\r\nStatus: forged",
            "C:\\data\u{7f}more",
            "C:\\data\u{85}more",
            r"C:\new<name>",
            r"C:\new|name",
            r"C:\new?name",
            r"C:\new*name",
            r"C:\new:stream",
            r"C:\trailing dot.\data",
            r"C:\trailing space \data",
            r"C:\data\..\other",
            r"C:\data\.",
        ] {
            for slot in 0..4 {
                let mut paths = [MSI_EXE, PACKAGE, MSI_LOG, r"C:\data"];
                paths[slot] = bad;
                let error = msi_arguments(
                    Path::new(paths[0]),
                    Path::new(paths[1]),
                    Path::new(paths[2]),
                    Some(Path::new(paths[3])),
                )
                .expect_err(bad);
                assert_eq!(
                    error.kind(),
                    io::ErrorKind::InvalidInput,
                    "slot {slot}: {bad:?}"
                );
            }
        }
    }

    #[test]
    fn raw_msi_builder_bounds_entire_command_with_argv0_quotes_space_and_nul() {
        let build = |paths: &[String; 4]| {
            msi_arguments(
                Path::new(&paths[0]),
                Path::new(&paths[1]),
                Path::new(&paths[2]),
                Some(Path::new(&paths[3])),
            )
        };
        let base = [MSI_EXE, PACKAGE, MSI_LOG, r"C:\data"].map(str::to_owned);
        let available = MAX_MSI_COMMAND_LINE
            - (base[0].encode_utf16().count() + build(&base).unwrap().encode_utf16().count() + 4);
        for slot in 0..4 {
            let mut paths = base.clone();
            paths[slot].push_str(&"x".repeat(available));
            let args = build(&paths).unwrap();
            assert_eq!(
                paths[0].encode_utf16().count() + args.encode_utf16().count() + 4,
                MAX_MSI_COMMAND_LINE,
                "slot {slot}"
            );
            paths[slot].push('x');
            assert_eq!(
                build(&paths).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        let mut paths = base;
        paths[3].push_str(&"x".repeat(available - 2));
        paths[3].push('😀'); // Two UTF-16 units, not one character/four UTF-8 bytes.
        assert!(build(&paths).is_ok());
        paths[3].push('😀');
        assert_eq!(
            build(&paths).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn raw_msi_builder_bounds_upgrade_without_a_fresh_root_too() {
        let baseline = msi_arguments(
            Path::new(MSI_EXE),
            Path::new(PACKAGE),
            Path::new(MSI_LOG),
            None,
        )
        .unwrap();
        let available = MAX_MSI_COMMAND_LINE
            - (MSI_EXE.encode_utf16().count() + baseline.encode_utf16().count() + 4);
        let mut log = format!("{MSI_LOG}{}", "x".repeat(available));
        assert!(
            msi_arguments(
                Path::new(MSI_EXE),
                Path::new(PACKAGE),
                Path::new(&log),
                None
            )
            .is_ok()
        );
        log.push('x');
        assert_eq!(
            msi_arguments(
                Path::new(MSI_EXE),
                Path::new(PACKAGE),
                Path::new(&log),
                None
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::InvalidInput
        );
    }

    fn source(root: &str) -> Context {
        Context {
            pid: 1,
            created: 2,
            executable: "winmng.exe".into(),
            root: root.into(),
            cwd: "cwd".into(),
            args: vec![],
            environment: vec![],
            service: false,
            stop_event: "event".into(),
            desktop: r"WinSta0\Default".into(),
            owner: None,
        }
    }

    #[test]
    fn legacy_service_never_adopts_the_console_home_as_its_data_root() {
        let installed = Installed {
            install_folder: "installed".into(),
            data_folder: "service-data".into(),
            service: true,
            path: false,
        };
        let same = |a: &Path, b: &Path| Ok(a == b);
        // No override means let v2.0.1's AppSearch restore DATADIR/PATH=0.
        assert_eq!(
            selected_root(None, None, Some(&installed), same).unwrap(),
            None
        );
        assert!(selected_root(Some("console-home".into()), None, Some(&installed), same).is_err());
        assert!(
            selected_root(None, Some(&source("console-home")), Some(&installed), same).is_err()
        );
        assert_eq!(
            selected_root(Some("service-data".into()), None, Some(&installed), same).unwrap(),
            Some("service-data".into())
        );
        assert!(!installed.path);
    }

    #[test]
    fn console_restart_root_stays_separate_from_msi_datadir_and_fresh_install_can_adopt_it() {
        let installed = Installed {
            install_folder: "installed".into(),
            data_folder: "msi-data".into(),
            service: false,
            path: false,
        };
        let context = source("console-home");
        let same = |a: &Path, b: &Path| Ok(a == b);
        assert_eq!(
            selected_root(None, Some(&context), Some(&installed), same).unwrap(),
            Some("console-home".into())
        );
        assert_eq!(
            selected_root(None, Some(&context), None, same).unwrap(),
            Some("console-home".into())
        );
        assert!(selected_root(Some("different-root".into()), Some(&context), None, same).is_err());
        assert_eq!(installed.data_folder, Path::new("msi-data"));
    }

    #[test]
    fn msi_success_does_not_hide_failures_or_require_an_automatic_reboot() {
        for code in [0, 1641, 3010] {
            assert!(successful_exit(code));
        }
        for code in [-1, 1, 1603, 1618, 1638] {
            assert!(!successful_exit(code));
        }
    }

    #[test]
    fn console_restart_cannot_be_skipped_by_failed_status_publication() {
        let mut restarted = false;
        let result = restart_after_publication(
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "status reader blocks replacement",
            )),
            || {
                restarted = true;
                Ok(())
            },
        );
        assert!(restarted);
        assert!(result.unwrap_err().to_string().contains("WinMNG restarted"));
    }

    #[test]
    fn restart_and_publication_failures_remain_visible_together() {
        let error =
            restart_after_publication(Err(std::io::Error::other("publication fixture")), || {
                Err(std::io::Error::other("restart fixture"))
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("publication fixture") && error.contains("restart fixture"));
        assert!(restart_after_publication(Ok(()), || Ok(())).is_ok());
        assert!(
            restart_after_publication(Ok(()), || Err(std::io::Error::other("restart fixture")))
                .unwrap_err()
                .to_string()
                .contains("restart fixture")
        );
    }

    #[test]
    fn restart_keeps_runtime_settings_but_never_replays_one_shot_modes() {
        let args = [
            "--background",
            "--admin",
            "--windows-service",
            "--root",
            "old",
            "--host",
            "original",
            "--port",
            "7",
            "--server",
            "https://relay.example.test",
            "--outbound-only",
            "--remote-fps",
            "25",
        ]
        .map(str::to_owned);
        let args = restart_arguments(args, Path::new("C:/retained data"), "127.0.0.1", 8765);
        assert_eq!(
            &args[args.len() - 6..],
            [
                "--root",
                "C:/retained data",
                "--host",
                "127.0.0.1",
                "--port",
                "8765"
            ]
        );
        assert!(args.iter().any(|arg| arg == "--outbound-only"));
        assert!(args.iter().any(|arg| arg == "https://relay.example.test"));
        for mode in ["--background", "--admin", "--windows-service", "old"] {
            assert!(!args.iter().any(|arg| arg == mode));
        }
    }

    #[test]
    fn scm_command_line_quoting_keeps_unicode_quotes_and_trailing_slashes() {
        assert_eq!(quote(""), "\"\"");
        assert_eq!(quote("C:\\Tiếng Việt & !\\"), "\"C:\\Tiếng Việt & !\\\\\"");
        assert_eq!(quote("a\\\"b"), "\"a\\\\\\\"b\"");
    }

    #[test]
    fn handoff_names_and_upgrade_family_are_stable() {
        assert_eq!(CONTEXT_ENV, "WINMNG_INSTALL_CONTEXT");
        assert_eq!(READY_ENV, "WINMNG_INSTALL_READY_EVENT");
        assert_eq!(UPGRADE_CODE, "{57E9B911-2C44-49B3-A1E5-9CC639865016}");
        let previous = Installed {
            install_folder: "installed".into(),
            data_folder: "data".into(),
            service: false,
            path: false,
        };
        let json = serde_json::to_vec(&previous).unwrap();
        assert_eq!(
            serde_json::from_slice::<Installed>(&json).unwrap(),
            previous
        );
        let context = Context {
            pid: 1,
            created: 2,
            executable: "winmng.exe".into(),
            root: "data".into(),
            cwd: "cwd".into(),
            args: vec![],
            environment: vec![],
            service: false,
            stop_event: "event".into(),
            desktop: r"WinSta0\Default".into(),
            owner: None,
        };
        assert_eq!(
            serde_json::from_slice::<Context>(&serde_json::to_vec(&context).unwrap())
                .unwrap()
                .created,
            2
        );
    }
}
