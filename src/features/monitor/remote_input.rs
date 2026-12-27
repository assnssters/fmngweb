//! HTTP fallback requests have no persistent socket to own a mouse press.
//! Keep one bounded task per drag until release, logout, revocation or idle.
use super::{
    ApiError, Arc, CaptureConfig, Duration, HashMap, Instant, IntoResponse, Json, Mutex,
    RemoteState, Response, StatusCode, Value, capture_config, err, execute_desktop_input, json,
    proxy_json, watch,
};
use crate::auth::SessionLease;
use tokio::sync::oneshot;

const MAX_DRAGS: usize = 24;
const DRAG_IDLE: Duration = Duration::from_secs(60);
type Reply = Result<Response, ApiError>;
type Release = (Value, oneshot::Sender<Reply>);

fn successful(result: &Reply) -> bool {
    result
        .as_ref()
        .is_ok_and(|response| response.status().is_success())
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Button {
    viewer: String,
    session: Option<u32>,
    source: Option<String>,
    monitor: usize,
    button: String,
}

struct Drag {
    id: Option<u64>,
    last_motion: Instant,
    release: Option<oneshot::Sender<Release>>,
}

#[derive(Default)]
pub(super) struct HttpDrags(Mutex<HashMap<Button, Drag>>);

fn release_packet(cfg: &CaptureConfig, press: &Value) -> Value {
    // Build a mouseup from the accepted press only. Do not forward arbitrary
    // client fields or move the pointer back to the start of the drag.
    json!({"action":"mouseup", "button":press["button"].as_str().unwrap_or("left"),
        "type":if press["type"] == "touch" {"touch"} else {"mouse"}, "monitor":cfg.monitor,
        "allow_input":true})
}

pub(super) async fn release(state: &Arc<RemoteState>, mut cfg: CaptureConfig, press: &Value) {
    cfg.allow_input = true;
    let data = release_packet(&cfg, press);
    let _ = execute_desktop_input(state.clone(), cfg, data, true).await;
}

async fn dispatch(
    state: &Arc<RemoteState>,
    cfg: CaptureConfig,
    data: Value,
    cleanup: bool,
) -> Reply {
    if let Some(sid) = cfg
        .session_id
        .filter(|s| *s != crate::windows_agent::own_session_id())
    {
        if !cleanup && !capture_config(state).allow_input {
            return Err(err(StatusCode::FORBIDDEN, "Remote input is disabled"));
        }
        return proxy_json(state, sid, reqwest::Method::POST, "/action", Some(data)).await;
    }
    execute_desktop_input(state.clone(), cfg, data, cleanup).await?;
    Ok(Json(json!({"status":"ok"})).into_response())
}

async fn idle(state: &RemoteState, key: &Button) {
    loop {
        let Some(deadline) = state
            .http_drags
            .0
            .lock()
            .ok()
            .and_then(|map| map.get(key).map(|drag| drag.last_motion + DRAG_IDLE))
        else {
            return;
        };
        if deadline <= Instant::now() {
            return;
        }
        tokio::time::sleep_until(deadline.into()).await;
    }
}

pub(super) async fn http_action(
    state: Arc<RemoteState>,
    viewer: String,
    cfg: CaptureConfig,
    data: Value,
    lease: SessionLease,
    mut revoked: watch::Receiver<()>,
) -> Reply {
    let action = data["action"].as_str().unwrap_or_default();
    if !matches!(action, "mousedown" | "mouseup" | "mousemove") {
        return dispatch(&state, cfg, data, false).await;
    }
    let key = Button {
        viewer,
        session: cfg.session_id,
        monitor: cfg.monitor,
        source: cfg
            .source
            .clone()
            .or_else(|| cfg.resolved_source.as_ref().map(|s| s.0.clone())),
        button: data["button"].as_str().unwrap_or("left").into(),
    };
    let lock = || {
        state.http_drags.0.lock().map_err(|_| {
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Desktop input lock poisoned",
            )
        })
    };
    if action == "mousemove" {
        {
            let mut map = lock()?;
            for (button, drag) in map.iter_mut() {
                if button.viewer == key.viewer
                    && button.session == key.session
                    && button.monitor == key.monitor
                    && button.source == key.source
                {
                    drag.last_motion = Instant::now();
                }
            }
        }
        return dispatch(&state, cfg, data, false).await;
    }
    // Optional for legacy HTTP clients. The login and desktop still own the
    // drag; the ID distinguishes successive presses of the same button.
    let id = data
        .get("drag_id")
        .map(|v| {
            v.as_u64()
                .filter(|id| *id <= 9_007_199_254_740_991)
                .ok_or_else(|| err(StatusCode::BAD_REQUEST, "Invalid drag ID"))
        })
        .transpose()?;
    let (reply, received) = oneshot::channel();
    if action == "mousedown" {
        let (release_tx, release_rx) = oneshot::channel();
        {
            let mut map = lock()?;
            if map.contains_key(&key) {
                return Err(err(StatusCode::CONFLICT, "Mouse button already held"));
            }
            if map.len() >= MAX_DRAGS {
                return Err(err(StatusCode::TOO_MANY_REQUESTS, "Desktop input is busy"));
            }
            map.insert(
                key.clone(),
                Drag {
                    id,
                    last_motion: Instant::now(),
                    release: Some(release_tx),
                },
            );
        }
        #[cfg(not(windows))]
        let cfg = {
            let mut cfg = cfg;
            cfg.environment.freeze_backend();
            cfg
        };
        // Finish the native call even if the POST is cancelled mid-press. A
        // fast mouseup waits here for the corresponding press to complete.
        tokio::spawn(async move {
            let cleanup = release_packet(&cfg, &data);
            let result = dispatch(&state, cfg.clone(), data, false).await;
            let response = if !successful(&result) {
                Some((reply, result))
            } else {
                let normal = if reply.send(result).is_err() {
                    None
                } else {
                    tokio::select! {
                        biased;
                        _ = revoked.changed() => None,
                        _ = lease.revoked() => None,
                        _ = idle(&state, &key) => None,
                        request = release_rx => request.ok(),
                    }
                };
                let response = match normal {
                    Some((up, reply)) => {
                        Some((reply, dispatch(&state, cfg.clone(), up, false).await))
                    }
                    None => None,
                };
                if !response
                    .as_ref()
                    .is_some_and(|(_, result)| successful(result))
                {
                    let _ = dispatch(&state, cfg, cleanup, true).await;
                }
                response
            };
            if let Ok(mut map) = state.http_drags.0.lock() {
                map.remove(&key);
            }
            if let Some((reply, result)) = response {
                let _ = reply.send(result);
            }
        });
    } else {
        let release = {
            let mut map = lock()?;
            if map.get(&key).and_then(|drag| drag.id) != id {
                // A retry after a lost response must not release a newer drag
                // or inject another native mouseup after its owner has gone.
                return Ok(Json(json!({"status":"ok"})).into_response());
            }
            if let Some(drag) = map.get_mut(&key) {
                Some(
                    drag.release
                        .take()
                        .ok_or_else(|| err(StatusCode::CONFLICT, "Release in progress"))?,
                )
            } else {
                None
            }
        };
        let Some(release) = release else {
            return dispatch(&state, cfg, data, false).await;
        };
        let _ = release.send((data, reply));
    }
    received
        .await
        .map_err(|_| err(StatusCode::CONFLICT, "Desktop drag ended"))?
}
