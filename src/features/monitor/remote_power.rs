//! Manager-only route. A null session names this machine (power) or the
//! manager's own interactive login (lock/logoff), never a guessed console.
use super::{RemoteState, err};
use crate::{ApiError, AppState};
use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, MutexGuard};

const DELAY: Duration = Duration::from_secs(60);
const TIMEOUT: Duration = Duration::from_secs(5);
const DISABLED: &str = "Remote input is disabled in remote_desktop.allow_input";
const NO_SESSION: &str = "No verified active graphical session for this target";
const NO_PENDING: &str = "No matching shutdown or reboot scheduled by this manager";
const PENDING: &str = "A shutdown or reboot is already scheduled";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PowerRequest {
    action: String,
    #[serde(default)]
    confirm: String,
    // Require an explicit null for the local target. Missing must not default
    // to a machine-wide action if a client misspells/omits the destination.
    #[serde(deserialize_with = "Option::deserialize")]
    session_id: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Shutdown,
    Reboot,
    Cancel,
    Logoff,
    Lock,
}

impl PowerRequest {
    fn validate(&self) -> Result<Action, ApiError> {
        let action = match self.action.as_str() {
            "shutdown" => Action::Shutdown,
            "reboot" => Action::Reboot,
            "cancel" => Action::Cancel,
            "logoff" => Action::Logoff,
            "lock" => Action::Lock,
            _ => return Err(err(StatusCode::BAD_REQUEST, "Invalid power action")),
        };
        if self.confirm != self.action {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "Power confirmation must match action",
            ));
        }
        if let Some(id) = self.session_id {
            if !matches!(action, Action::Lock | Action::Logoff) {
                return Err(err(
                    StatusCode::BAD_REQUEST,
                    "Machine power actions require session_id: null",
                ));
            }
            if !(1..=47535).contains(&id) {
                return Err(err(StatusCode::BAD_REQUEST, "Invalid desktop session ID"));
            }
            #[cfg(not(windows))]
            return Err(err(
                StatusCode::NOT_IMPLEMENTED,
                "Numeric session IDs require Windows",
            ));
        }
        Ok(action)
    }
}

fn require_input(remote: &RemoteState) -> Result<(), ApiError> {
    match remote.desktop_config.lock() {
        Ok(c) if c.allow_input && c.allow_power => Ok(()),
        Ok(c) if c.allow_input => Err(err(
            StatusCode::FORBIDDEN,
            "Power actions require remote_desktop.allow_power in config.json",
        )),
        _ => Err(err(StatusCode::FORBIDDEN, DISABLED)),
    }
}

// One operation at a time. Only offer cancellation for our own live schedule.
struct Pending {
    expires: Instant,
    #[cfg(target_os = "linux")]
    scheduled: String,
}
static POWER: Mutex<Option<Pending>> = Mutex::const_new(None);
type Slot = MutexGuard<'static, Option<Pending>>;

fn delay_seconds(action: Action, pending: &mut Option<Pending>) -> Result<u64, ApiError> {
    if pending
        .as_ref()
        .is_some_and(|p| p.expires <= Instant::now())
    {
        *pending = None;
    }
    match action {
        Action::Shutdown | Action::Reboot if pending.is_some() => {
            Err(err(StatusCode::CONFLICT, PENDING))
        }
        Action::Shutdown | Action::Reboot => Ok(DELAY.as_secs()),
        Action::Cancel if pending.is_none() => Err(err(StatusCode::CONFLICT, NO_PENDING)),
        _ => Ok(0),
    }
}

fn timeout_error() -> ApiError {
    err(
        StatusCode::GATEWAY_TIMEOUT,
        "Power request timed out; check the machine before retrying",
    )
}

pub(super) async fn power(
    State(state): State<AppState>,
    Json(req): Json<PowerRequest>,
) -> Result<Json<Value>, ApiError> {
    require_input(&state.remote)?;
    let action = req.validate()?;
    let mut slot = POWER.try_lock().map_err(|_| {
        err(
            StatusCode::TOO_MANY_REQUESTS,
            "Another power request is in progress",
        )
    })?;
    let delay = delay_seconds(action, &mut slot)?;
    tokio::time::timeout(TIMEOUT, apply(state, action, req.session_id, slot))
        .await
        .map_err(|_| timeout_error())??;
    Ok(Json(
        json!({"status":"ok", "action":req.action, "session_id":req.session_id, "delay_seconds":delay}),
    ))
}

#[cfg(not(any(windows, target_os = "linux")))]
async fn apply(_: AppState, _: Action, _: Option<u32>, _: Slot) -> Result<(), ApiError> {
    Err(err(
        StatusCode::NOT_IMPLEMENTED,
        "Power control is unavailable on this platform",
    ))
}

#[cfg(target_os = "linux")]
use linux::apply;

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::{process::Stdio, time::SystemTime};
    use tokio::{io::AsyncReadExt, process::Command};

    enum Tool {
        Login,
        Logind(&'static str),
        Gnome(u32),
    }
    use Tool::*;

    async fn run(tool: Tool, args: &[&str]) -> Result<String, ApiError> {
        // No inherited bus addresses, agent prompts, pager, PATH search or shell.
        let mut cmd = Command::new(match tool {
            Login => "/usr/bin/loginctl",
            _ => "/usr/bin/busctl",
        });
        cmd.arg("--no-pager");
        match tool {
            Login => cmd.arg("--no-ask-password"),
            Logind(verb) => cmd.args([
                "--allow-interactive-authorization=no",
                "--system",
                verb,
                "org.freedesktop.login1",
                "/org/freedesktop/login1",
                "org.freedesktop.login1.Manager",
            ]),
            Gnome(uid) => cmd
                .arg(format!("--address=unix:path=/run/user/{uid}/bus"))
                .args([
                    "--allow-interactive-authorization=no",
                    "--auto-start=no",
                    "call",
                    "org.gnome.SessionManager",
                    "/org/gnome/SessionManager",
                    "org.gnome.SessionManager",
                ]),
        };
        let mut child = cmd
            .env_clear()
            .current_dir("/")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| {
                err(
                    StatusCode::NOT_IMPLEMENTED,
                    "Local systemd tools are unavailable",
                )
            })?;
        let mut out = String::new();
        child
            .stdout
            .take()
            .unwrap()
            .take(4097)
            .read_to_string(&mut out)
            .await?;
        if out.len() > 4096 || !child.wait().await?.success() {
            return Err(err(
                StatusCode::SERVICE_UNAVAILABLE,
                "Power request failed; check desktop support and OS permissions",
            ));
        }
        out.truncate(out.trim_end().len());
        Ok(out)
    }

    fn graphical_session(info: &str, uid: u32) -> Option<&str> {
        let property = |key: &str| info.lines().find_map(|line| line.strip_prefix(key));
        let id = property("Id=")?;
        let digits = id.strip_prefix('c').unwrap_or(id);
        (!digits.is_empty()
            && digits.len() <= 10
            && digits.bytes().all(|b| b.is_ascii_digit())
            && property("User=")?.parse::<u32>().ok()? == uid
            && property("Class=")? == "user"
            && matches!(property("Type=")?, "x11" | "wayland")
            && property("Remote=")? == "no"
            && property("Active=")? == "yes")
            .then_some(id)
    }

    fn single_login(info: &str, id: &str) -> bool {
        ["Display=", "Sessions="]
            .into_iter()
            .all(|key| info.lines().any(|s| s.strip_prefix(key) == Some(id)))
    }

    async fn session(remote: &RemoteState, action: Action) -> Result<(), ApiError> {
        let uid = unsafe { libc::geteuid() };
        let query = [
            "-pId",
            "-pUser",
            "-pClass",
            "-pType",
            "-pRemote",
            "-pActive",
            "show-session",
            "self",
        ];
        let info = run(Login, &query).await.ok();
        let id = info
            .as_deref()
            .and_then(|s| graphical_session(s, uid))
            .ok_or_else(|| err(StatusCode::NOT_IMPLEMENTED, NO_SESSION))?;
        if action == Action::Lock {
            require_input(remote)?;
            run(Login, &["lock-session", id]).await?;
        } else {
            // The GNOME bus is per user. Reject multiple logins and never fall
            // back to terminating the session's processes or the whole user.
            let user = run(
                Login,
                &["-pDisplay", "-pSessions", "show-user", &uid.to_string()],
            )
            .await?;
            if !single_login(&user, id) {
                return Err(err(
                    StatusCode::CONFLICT,
                    "Logoff requires a single verified graphical login",
                ));
            }
            require_input(remote)?;
            // GNOME mode 1 skips the extra prompt but respects inhibitors.
            run(Gnome(uid), &["Logout", "u", "1"]).await?;
        }
        Ok(())
    }

    pub(super) async fn apply(
        state: AppState,
        action: Action,
        _: Option<u32>,
        mut slot: Slot,
    ) -> Result<(), ApiError> {
        let kind = match action {
            Action::Lock | Action::Logoff => return session(&state.remote, action).await,
            Action::Shutdown => "poweroff",
            Action::Reboot => "reboot",
            Action::Cancel => "",
        };
        let current = run(Logind("get-property"), &["ScheduledShutdown"]).await?;
        require_input(&state.remote)?;
        if action == Action::Cancel {
            if !slot
                .as_ref()
                .is_some_and(|p| p.scheduled == current && p.expires > Instant::now())
            {
                *slot = None;
                return Err(err(StatusCode::CONFLICT, NO_PENDING));
            }
            let result = run(Logind("call"), &["CancelScheduledShutdown"]).await?;
            *slot = None;
            if result != "b true" {
                return Err(err(StatusCode::CONFLICT, NO_PENDING));
            }
        } else {
            // A fresh logind may report zero; after cancel it uses USEC_INFINITY.
            if !matches!(
                current.as_str(),
                "(st) \"\" 0" | "(st) \"\" 18446744073709551615"
            ) {
                return Err(err(StatusCode::CONFLICT, PENDING));
            }
            let at = (SystemTime::now() + DELAY)
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_err(|_| err(StatusCode::SERVICE_UNAVAILABLE, "Invalid system clock"))?
                .as_micros();
            *slot = Some(Pending {
                expires: Instant::now() + DELAY,
                scheduled: format!("(st) \"{kind}\" {at}"),
            });
            let schedule = ["ScheduleShutdown", "st", kind, &at.to_string()];
            if let Err(error) = run(Logind("call"), &schedule).await {
                *slot = None;
                return Err(error);
            }
        }
        Ok(())
    }

    #[test]
    fn session_must_be_local_active_graphical_and_owned() {
        let valid = "Id=c4\nUser=1000\nClass=user\nType=x11\nRemote=no\nActive=yes";
        assert_eq!(graphical_session(valid, 1000), Some("c4"));
        for (from, to) in [
            ("c4", "self"),
            ("c4", "--all"),
            ("1000", "99"),
            ("=user", "=greeter"),
            ("x11", "tty"),
            ("no", "yes"),
            ("yes", "no"),
            ("Active=", ""),
        ] {
            assert!(graphical_session(&valid.replace(from, to), 1000).is_none());
        }
        assert!(single_login("Display=c4\nSessions=c4", "c4"));
        assert!(!single_login("Display=c4\nSessions=c4 5", "c4"));
        assert!(!single_login("Display=5\nSessions=c4", "c4"));
    }
}

#[cfg(windows)]
async fn apply(
    state: AppState,
    action: Action,
    id: Option<u32>,
    mut slot: Slot,
) -> Result<(), ApiError> {
    use crate::windows_agent;
    use std::ptr::null;
    use windows_sys::Win32::{
        Foundation::*,
        System::RemoteDesktop::{WTS_CURRENT_SERVER_HANDLE, WTSLogoffSession},
    };

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn InitiateSystemShutdownExW(
            machine: *const u16,
            message: *const u16,
            seconds: u32,
            force: i32,
            reboot: i32,
            reason: u32,
        ) -> i32;
        fn AbortSystemShutdownW(machine: *const u16) -> i32;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn LockWorkStation() -> i32;
    }

    // Blocking Win32 calls retain the slot even if the HTTP caller times out.
    let deadline = Instant::now() + TIMEOUT;
    tokio::task::spawn_blocking(move || {
        let mut target = 0;
        if matches!(action, Action::Lock | Action::Logoff) {
            let own = windows_agent::own_session_id();
            target = id.unwrap_or(own);
            if target == 0
                || !windows_agent::sessions().iter().any(|s| {
                    s["session_id"] == target
                        && s["state"] == 0
                        && windows_agent::session_controllable(s)
                })
            {
                return Err(err(StatusCode::CONFLICT, NO_SESSION));
            }
            if action == Action::Lock && target != own {
                return Err(err(
                    StatusCode::NOT_IMPLEMENTED,
                    "Windows can only lock the manager's interactive session",
                ));
            }
        }
        require_input(&state.remote)?;
        if Instant::now() >= deadline {
            return Err(timeout_error());
        }
        // Recheck the cancellation window after waiting for a blocking worker.
        delay_seconds(action, &mut slot)?;
        let expires = Instant::now() + DELAY;
        // Null machine/server always means this host. Unlike shutdown.exe with
        // a positive timeout, this explicitly leaves force-close disabled.
        let success = unsafe {
            match action {
                Action::Shutdown | Action::Reboot => InitiateSystemShutdownExW(
                    null(),
                    null(),
                    DELAY.as_secs() as u32,
                    0,
                    i32::from(action == Action::Reboot),
                    0x8000_0000,
                ),
                Action::Cancel => AbortSystemShutdownW(null()),
                Action::Logoff => WTSLogoffSession(WTS_CURRENT_SERVER_HANDLE, target, 0),
                Action::Lock => LockWorkStation(),
            }
        };
        if success == 0 {
            return Err(match unsafe { GetLastError() } {
                ERROR_PRIVILEGE_NOT_HELD | ERROR_ACCESS_DENIED => {
                    err(StatusCode::FORBIDDEN, "Windows denied the power request")
                }
                ERROR_SHUTDOWN_IN_PROGRESS | ERROR_SHUTDOWN_IS_SCHEDULED => {
                    err(StatusCode::CONFLICT, PENDING)
                }
                ERROR_NO_SHUTDOWN_IN_PROGRESS => {
                    *slot = None;
                    err(StatusCode::CONFLICT, NO_PENDING)
                }
                _ => err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Windows could not process the power request",
                ),
            });
        }
        match action {
            Action::Shutdown | Action::Reboot => *slot = Some(Pending { expires }),
            Action::Cancel => *slot = None,
            _ => (),
        }
        Ok(())
    })
    .await
    .map_err(|_| err(StatusCode::SERVICE_UNAVAILABLE, "Power worker failed"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_permission_is_checked_again_after_revocation() {
        let remote = RemoteState::with_config(Default::default());
        remote.desktop_config.lock().unwrap().allow_input = true;
        assert!(matches!(
            require_input(&remote),
            Err(ApiError(StatusCode::FORBIDDEN, _))
        ));
        remote.desktop_config.lock().unwrap().allow_power = true;
        assert!(require_input(&remote).is_ok());
        remote.desktop_config.lock().unwrap().allow_input = false;
        assert!(matches!(
            require_input(&remote),
            Err(ApiError(StatusCode::FORBIDDEN, _))
        ));
    }

    #[test]
    fn only_a_live_schedule_can_be_cancelled_or_block_another_schedule() {
        let mut pending = Some(Pending {
            expires: Instant::now() + DELAY,
            #[cfg(target_os = "linux")]
            scheduled: String::new(),
        });
        assert_eq!(delay_seconds(Action::Cancel, &mut pending).unwrap(), 0);
        assert!(delay_seconds(Action::Reboot, &mut pending).is_err());
        pending.as_mut().unwrap().expires = Instant::now();
        assert!(delay_seconds(Action::Cancel, &mut pending).is_err());
        assert!(pending.is_none());
        assert_eq!(delay_seconds(Action::Shutdown, &mut pending).unwrap(), 60);
    }

    #[test]
    fn only_exact_confirmed_actions_are_allowed() {
        for name in [
            "shutdown",
            "reboot",
            "cancel",
            "logoff",
            "lock",
            "",
            "Restart",
            "lock ",
            "shutdown -f",
        ] {
            let mut req = PowerRequest {
                action: name.into(),
                confirm: name.into(),
                session_id: None,
            };
            assert_eq!(
                req.validate().is_ok(),
                matches!(name, "shutdown" | "reboot" | "cancel" | "logoff" | "lock")
            );
            req.confirm.push(' ');
            assert!(req.validate().is_err());
        }
    }

    #[test]
    fn destinations_cannot_be_ignored_or_redirected() {
        for name in ["shutdown", "reboot", "cancel", "logoff", "lock"] {
            for id in [0, 1, 47535, 47536, u32::MAX] {
                let req = PowerRequest {
                    action: name.into(),
                    confirm: name.into(),
                    session_id: Some(id),
                };
                assert_eq!(
                    req.validate().is_ok(),
                    cfg!(windows) && matches!(name, "lock" | "logoff") && (1..=47535).contains(&id)
                );
            }
        }
        for bad in [
            json!({"action":"shutdown", "confirm":"shutdown"}),
            json!({"action":"lock", "confirm":"lock", "session_id":"1"}),
            json!({"action":"lock", "confirm":"lock", "session_id":null, "host":"other"}),
            json!({"action":"lock", "confirm":"lock", "session_id":null, "allow_input":true}),
        ] {
            assert!(serde_json::from_value::<PowerRequest>(bad).is_err());
        }
    }
}
