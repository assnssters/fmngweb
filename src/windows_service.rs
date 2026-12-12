//! Windows Service Control Manager adapter. Installation stays in the MSI;
//! this module only runs the same manager under SCM and forwards stop requests.

pub fn dispatch() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    {
        native::dispatch().map_err(Into::into)
    }
    #[cfg(not(windows))]
    {
        Err("--windows-service requires Windows".into())
    }
}

pub fn notify_ready() -> std::io::Result<()> {
    #[cfg(windows)]
    if is_service() {
        native::ready()?;
    }
    Ok(())
}

#[cfg(windows)]
pub fn is_service() -> bool {
    native::is_service()
}

#[cfg(windows)]
pub async fn shutdown_requested() {
    native::shutdown_requested().await;
}

#[cfg(windows)]
mod native {
    use std::{
        ffi::c_void,
        io,
        ptr::null_mut,
        sync::{
            Mutex, OnceLock,
            atomic::{AtomicBool, Ordering},
        },
    };

    const SERVICE_NAME: &str = "WinMNG";
    const STOPPED: u32 = 1;
    const START_PENDING: u32 = 2;
    const STOP_PENDING: u32 = 3;
    const RUNNING: u32 = 4;
    const STOP: u32 = 1;
    const INTERROGATE: u32 = 4;
    const SHUTDOWN: u32 = 5;
    const ERROR_SERVICE_SPECIFIC_ERROR: u32 = 1066;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ServiceStatus {
        service_type: u32,
        current_state: u32,
        controls_accepted: u32,
        win32_exit_code: u32,
        service_specific_exit_code: u32,
        checkpoint: u32,
        wait_hint: u32,
    }

    #[repr(C)]
    struct ServiceTableEntry {
        name: *mut u16,
        main: Option<unsafe extern "system" fn(u32, *mut *mut u16)>,
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn StartServiceCtrlDispatcherW(table: *const ServiceTableEntry) -> i32;
        fn RegisterServiceCtrlHandlerExW(
            name: *const u16,
            handler: Option<unsafe extern "system" fn(u32, u32, *mut c_void, *mut c_void) -> u32>,
            context: *mut c_void,
        ) -> *mut c_void;
        fn SetServiceStatus(handle: *mut c_void, status: *const ServiceStatus) -> i32;
    }

    struct State {
        // Store the opaque SCM handle as an integer so the synchronized state
        // is Send. Only SCM owns and closes this handle.
        handle: usize,
        status: ServiceStatus,
    }

    static SERVICE: AtomicBool = AtomicBool::new(false);
    static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
    static STOP_NOTIFY: OnceLock<tokio::sync::Notify> = OnceLock::new();
    static STATE: Mutex<Option<State>> = Mutex::new(None);
    static FAILURE: Mutex<Option<String>> = Mutex::new(None);

    fn status(state: u32, failed: bool) -> ServiceStatus {
        let pending = state == START_PENDING || state == STOP_PENDING;
        ServiceStatus {
            service_type: 0x10, // SERVICE_WIN32_OWN_PROCESS
            current_state: state,
            controls_accepted: if state == RUNNING { 1 | 4 } else { 0 },
            win32_exit_code: if failed {
                ERROR_SERVICE_SPECIFIC_ERROR
            } else {
                0
            },
            service_specific_exit_code: u32::from(failed),
            checkpoint: u32::from(pending),
            wait_hint: if pending { 30_000 } else { 0 },
        }
    }

    fn set_status(state: u32, failed: bool) -> io::Result<()> {
        let mut locked = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(current) = locked.as_mut() else {
            return Err(io::Error::other("SCM status handler is not registered"));
        };
        // A stop received during startup must not be overwritten by readiness.
        if state == RUNNING && STOP_REQUESTED.load(Ordering::Acquire) {
            return Ok(());
        }
        if current.status.current_state == STOPPED {
            return Ok(());
        }
        current.status = status(state, failed);
        if unsafe { SetServiceStatus(current.handle as *mut c_void, &current.status) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    unsafe extern "system" fn control(
        code: u32,
        _event: u32,
        _data: *mut c_void,
        _context: *mut c_void,
    ) -> u32 {
        match code {
            STOP | SHUTDOWN => {
                STOP_REQUESTED.store(true, Ordering::Release);
                if let Err(error) = set_status(STOP_PENDING, false) {
                    crate::logging::error(format!("Windows service stop status: {error}"));
                }
                STOP_NOTIFY
                    .get_or_init(tokio::sync::Notify::new)
                    .notify_one();
                0
            }
            INTERROGATE => {
                let locked = STATE.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(current) = locked.as_ref() {
                    unsafe { SetServiceStatus(current.handle as *mut c_void, &current.status) };
                }
                0
            }
            _ => 120, // ERROR_CALL_NOT_IMPLEMENTED
        }
    }

    unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
        let name: Vec<u16> = SERVICE_NAME.encode_utf16().chain([0]).collect();
        let handle =
            unsafe { RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(control), null_mut()) };
        if handle.is_null() {
            *FAILURE.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!(
                "Cannot register Windows service: {}",
                io::Error::last_os_error()
            ));
            return;
        }
        *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(State {
            handle: handle as usize,
            status: status(START_PENDING, false),
        });
        let result = set_status(START_PENDING, false)
            .map_err(|e| e.to_string())
            .and_then(|()| crate::run_runtime().map_err(|e| e.to_string()));
        let failed = result.is_err();
        if let Err(error) = result {
            crate::logging::error(format!("Windows service: {error}"));
            *FAILURE.lock().unwrap_or_else(|e| e.into_inner()) = Some(error);
        }
        if let Err(error) = set_status(STOPPED, failed) {
            *FAILURE.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(format!("Cannot report Windows service stopped: {error}"));
        }
    }

    pub fn dispatch() -> io::Result<()> {
        SERVICE.store(true, Ordering::Release);
        STOP_NOTIFY.get_or_init(tokio::sync::Notify::new);
        let mut name: Vec<u16> = SERVICE_NAME.encode_utf16().chain([0]).collect();
        let table = [
            ServiceTableEntry {
                name: name.as_mut_ptr(),
                main: Some(service_main),
            },
            ServiceTableEntry {
                name: null_mut(),
                main: None,
            },
        ];
        if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
            return Err(io::Error::other(format!(
                "Cannot connect to Windows Service Control Manager: {}. Start this mode through the WinMNG service.",
                io::Error::last_os_error()
            )));
        }
        if let Some(error) = FAILURE.lock().unwrap_or_else(|e| e.into_inner()).take() {
            return Err(io::Error::other(error));
        }
        Ok(())
    }

    pub fn is_service() -> bool {
        SERVICE.load(Ordering::Acquire)
    }

    pub fn ready() -> io::Result<()> {
        set_status(RUNNING, false)
    }

    pub async fn shutdown_requested() {
        let notify = STOP_NOTIFY.get_or_init(tokio::sync::Notify::new);
        while !STOP_REQUESTED.load(Ordering::Acquire) {
            // Notify retains a permit if SCM requested a stop between the
            // atomic check and registering this waiter.
            notify.notified().await;
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn states_only_accept_controls_once_running() {
            for state in [START_PENDING, STOP_PENDING, STOPPED] {
                assert_eq!(status(state, false).controls_accepted, 0);
            }
            assert_eq!(status(RUNNING, false).controls_accepted, 5);
            assert_eq!(status(RUNNING, false).wait_hint, 0);
            assert_eq!(status(STOP_PENDING, false).checkpoint, 1);
        }

        #[test]
        fn startup_failure_is_reported_to_scm() {
            let stopped = status(STOPPED, true);
            assert_eq!(stopped.win32_exit_code, ERROR_SERVICE_SPECIFIC_ERROR);
            assert_eq!(stopped.service_specific_exit_code, 1);
        }
    }
}
