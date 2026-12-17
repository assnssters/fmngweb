//! `--smoke-api`: authenticated API and PTY verification with temporary server data.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use winmng_client_core::tungstenite::Message;

use crate::{network::Client, options::Options};

pub async fn api(options: &Options) -> Result<(), String> {
    let password = options.password().map_err(|error| error.to_string())?;
    let client = Client::connect(&options.endpoint, options.verify_cert, &password, None).await?;
    let mut report = serde_json::Map::new();
    report.insert("endpoint".into(), json!(client.endpoint()));

    let metrics = client.request("GET", "/api/resource_manager", None).await?;
    require_object(&metrics, "resource_manager")?;
    report.insert("metrics".into(), json!(true));

    let processes = client
        .request(
            "GET",
            "/api/processes?offset=0&limit=5&filter=all&sort=cpu&order=desc",
            None,
        )
        .await?;
    require_object(&processes, "processes")?;
    report.insert("processes".into(), json!(true));

    let drives = client.request("GET", "/api/files/drives", None).await?;
    require_object(&drives, "files.drives")?;
    let default_path = drives["default_path"].as_str().unwrap_or("/");
    let listing = client
        .request(
            "POST",
            "/api/files/list",
            Some(json!({"path": default_path})),
        )
        .await?;
    require_object(&listing, "files.list")?;
    report.insert("files".into(), json!(true));

    let modules = client.request("GET", "/api/modules/list", None).await?;
    require_object(&modules, "modules.list")?;
    report.insert("modules".into(), json!(true));

    let settings = client.request("GET", "/api/server/settings", None).await?;
    if settings["http"]["protocol"].as_str().is_none() {
        return Err("server settings did not include http.protocol".into());
    }
    report.insert("settings".into(), json!(true));

    let monitors = client.request("GET", "/api/monitor/list", None).await?;
    if !monitors.is_array() && !monitors.is_object() {
        return Err("monitor list returned an unexpected type".into());
    }
    report.insert("monitors".into(), json!(true));

    let created = client
        .request("POST", "/api/shell/sessions", Some(json!({"type": "user"})))
        .await?;
    let sid = created["id"]
        .as_str()
        .ok_or_else(|| "shell session creation did not return an id".to_owned())?
        .to_owned();
    report.insert("shell_session".into(), json!(sid));

    let marker = format!("WINMNG_SMOKE_{}", std::process::id());
    let output = pty_roundtrip(&client, &sid, &marker).await;
    let cleanup = client
        .request(
            "DELETE",
            &format!("/api/shell/sessions/{}", crate::network::encode_query(&sid)),
            None,
        )
        .await;
    if let Err(error) = cleanup {
        return Err(format!("PTY session cleanup failed: {error}"));
    }
    match output {
        Ok(text) => {
            if !text.contains(&marker) {
                return Err("PTY did not echo the smoke-test marker".into());
            }
            report.insert("pty".into(), json!(true));
        }
        Err(error) => return Err(format!("PTY round-trip failed: {error}")),
    }

    report.insert("ok".into(), json!(true));
    println!(
        "{}",
        serde_json::to_string_pretty(&Value::Object(report)).map_err(|error| error.to_string())?
    );
    Ok(())
}

fn require_object(value: &Value, label: &str) -> Result<(), String> {
    value
        .as_object()
        .map(|_| ())
        .ok_or_else(|| format!("{label} did not return a JSON object"))
}

async fn pty_roundtrip(client: &Client, sid: &str, marker: &str) -> Result<String, String> {
    let path = format!(
        "/ws/shell?sid={}&output_ack=true&control=true",
        crate::network::encode_query(sid)
    );
    let socket = tokio::time::timeout(Duration::from_secs(10), client.websocket(&path))
        .await
        .map_err(|_| "terminal WebSocket timed out".to_owned())??;
    let (mut sender, mut receiver) = socket.split();
    let command = format!("printf '{marker}\\n'\r");
    tokio::time::timeout(
        Duration::from_secs(10),
        sender.send(Message::Text(command.into())),
    )
    .await
    .map_err(|_| "terminal input timed out".to_owned())?
    .map_err(|error| error.to_string())?;

    let mut collected = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(format!(
                "timed out waiting for marker; received: {collected:?}"
            ));
        }
        match tokio::time::timeout(remaining, receiver.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                let length = text.len();
                collected.push_str(&text);
                let ack = winmng_client_core::terminal::ack_message(length);
                sender
                    .send(Message::Text(ack.into()))
                    .await
                    .map_err(|error| error.to_string())?;
                if collected.contains(marker) {
                    return Ok(collected);
                }
            }
            Ok(Some(Ok(Message::Binary(bytes)))) => {
                if winmng_client_core::terminal::is_output_ack_hello(&bytes) {
                    continue;
                }
                if let Some(control) = winmng_client_core::terminal::control_packet(&bytes)
                    && control["controlled"].as_bool().unwrap_or(false)
                {
                    sender
                        .send(Message::Text(
                            winmng_client_core::terminal::control_message(true).into(),
                        ))
                        .await
                        .map_err(|error| error.to_string())?;
                }
            }
            Ok(Some(Ok(Message::Ping(payload)))) => {
                sender
                    .send(Message::Pong(payload))
                    .await
                    .map_err(|error| error.to_string())?;
            }
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) => {
                return Err(format!(
                    "terminal closed before marker; received: {collected:?}"
                ));
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(error))) => return Err(error.to_string()),
            Err(_) => return Err("timed out waiting for terminal output".into()),
        }
    }
}
