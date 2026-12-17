//! Thin UI-facing wrapper around the protocol client.
//!
//! The core crate exposes typed request helpers; the native panels need a
//! JSON-in/JSON-out request function plus local-file transfers. Every error is
//! converted into a bounded, user-visible string without credentials or URLs
//! that contain file paths.

use serde_json::{Value, json};
use winmng_client_core::{ConnectionOptions, Method, Session, WebSocket};

pub struct Client {
    session: Session,
}

impl Client {
    pub async fn connect(
        endpoint: &str,
        verify_cert: bool,
        password: &str,
        confirm: Option<&str>,
    ) -> Result<Self, String> {
        let options = ConnectionOptions {
            validate_certificates: verify_cert,
            request_timeout: std::time::Duration::from_secs(600),
            ..Default::default()
        };
        let session = Session::detect(endpoint, &options)
            .await
            .map_err(|error| error.to_string())?;
        session
            .login(password, confirm)
            .await
            .map_err(|error| error.to_string())?;
        Ok(Self { session })
    }

    pub fn endpoint(&self) -> String {
        self.session.endpoint().to_string()
    }

    pub async fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, String> {
        let result = match method {
            "GET" => self.session.get_json::<Value>(path).await,
            "POST" => {
                self.session
                    .post_json::<Value>(path, &body.unwrap_or_else(|| json!({})))
                    .await
            }
            "PUT" => {
                self.session
                    .put_json::<Value>(path, &body.unwrap_or_else(|| json!({})))
                    .await
            }
            "DELETE" => self.session.delete_json::<Value>(path).await,
            other => {
                return Err(format!("Unsupported request method: {other}"));
            }
        };
        result.map_err(|error| error.to_string())
    }

    /// Download a complete relative API URL into a local file atomically.
    pub async fn download(&self, remote_path: &str, local_path: &str) -> Result<(), String> {
        let destination = std::path::PathBuf::from(local_path);
        if destination.file_name().is_none() || local_path.ends_with(['/', '\\']) {
            return Err("Choose a local file path".into());
        }
        let parent = destination
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."));
        let name = destination
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| "Local filename must be valid UTF-8".to_owned())?;
        let temporary = parent.join(format!(
            ".{name}.winmng-{}-{}.part",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |time| time.as_nanos())
        ));
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .await
            .map_err(|error| format!("Open local file: {error}"))?;
        let result = self.session.download(remote_path, &mut file).await;
        drop(file);
        match result {
            Ok(_) => tokio::fs::rename(&temporary, &destination)
                .await
                .map_err(|error| {
                    let _ = std::fs::remove_file(&temporary);
                    format!("Save downloaded file: {error}")
                }),
            Err(error) => {
                let _ = tokio::fs::remove_file(&temporary).await;
                Err(error.to_string())
            }
        }
    }

    /// Upload one local regular file to a native server directory.
    pub async fn upload(&self, local_path: &str, remote_directory: &str) -> Result<(), String> {
        self.session
            .upload(remote_directory, local_path)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// Upload one local file to an arbitrary multipart API route with extra
    /// small text fields.
    pub async fn upload_to(
        &self,
        endpoint: &str,
        fields: &[(String, String)],
        file_field: &str,
        local_path: &str,
    ) -> Result<Value, String> {
        let path = std::path::PathBuf::from(local_path);
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| "Local filename must be valid UTF-8".to_owned())?
            .to_owned();
        let file = tokio::fs::File::open(&path)
            .await
            .map_err(|error| format!("Open local file: {error}"))?;
        let metadata = file
            .metadata()
            .await
            .map_err(|error| format!("Read local file: {error}"))?;
        if !metadata.is_file() {
            return Err("Upload source is not a regular file".into());
        }
        let refs: Vec<(&str, &str)> = fields
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        self.session
            .upload_fields(endpoint, &refs, file_field, &name, file, metadata.len())
            .await
            .map_err(|error| error.to_string())
    }

    pub async fn websocket(&self, path: &str) -> Result<WebSocket, String> {
        self.session
            .connect_ws(path)
            .await
            .map_err(|error| error.to_string())
    }
}

/// Encode a query component as UTF-8 percent-encoding.
pub fn encode_query(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

#[allow(dead_code)]
fn _method_is_send(_: Method) {}
