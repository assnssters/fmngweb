use std::{
    fmt,
    io::{self, Write},
    path::Path,
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use reqwest::{
    Method, StatusCode,
    header::{self, HeaderMap, HeaderValue},
    multipart::{Form, Part},
};
use serde::{Serialize, de::DeserializeOwned};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    sync::{Mutex, Semaphore},
};
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
    tungstenite::{client::IntoClientRequest, protocol::WebSocketConfig},
};
use tokio_util::io::ReaderStream;

use crate::{Endpoint, Error, Result, tls};

pub type WebSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Limits apply to each operation, including time spent waiting for a request
/// permit. WebSocket reads remain caller-driven and may be idle indefinitely;
/// handshakes have a deadline and the stream has bounded frame/message buffers.
#[derive(Clone, Debug)]
pub struct ConnectionOptions {
    /// Defaults to false: accept self-signed/untrusted/expired/name-mismatched
    /// certificates for both HTTPS and WSS. True uses the WebPKI root store.
    pub validate_certificates: bool,
    /// Additional DER-encoded trust anchors, used when validation is enabled.
    pub extra_root_certificates: Vec<Vec<u8>>,
    pub probe_timeout: Duration,
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    pub transfer_timeout: Duration,
    pub max_response_bytes: usize,
    pub max_request_bytes: usize,
    pub max_download_bytes: u64,
    pub max_upload_bytes: u64,
    pub max_websocket_message_bytes: usize,
    pub max_concurrent_requests: usize,
}

impl Default for ConnectionOptions {
    fn default() -> Self {
        Self {
            validate_certificates: false,
            extra_root_certificates: Vec::new(),
            probe_timeout: Duration::from_secs(3),
            connect_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(30),
            transfer_timeout: Duration::from_secs(300),
            max_response_bytes: 16 * 1024 * 1024,
            max_request_bytes: 16 * 1024 * 1024,
            max_download_bytes: 16 * 1024 * 1024 * 1024,
            max_upload_bytes: 16 * 1024 * 1024 * 1024,
            max_websocket_message_bytes: 24 * 1024 * 1024,
            max_concurrent_requests: 8,
        }
    }
}

impl ConnectionOptions {
    fn validate(&self) -> Result<()> {
        if [
            self.probe_timeout,
            self.connect_timeout,
            self.request_timeout,
            self.transfer_timeout,
        ]
        .into_iter()
        .any(|duration| duration.is_zero())
        {
            return Err(Error::InvalidOptions("timeouts must be greater than zero"));
        }
        if self.max_response_bytes == 0
            || self.max_request_bytes == 0
            || self.max_download_bytes == 0
            || self.max_upload_bytes == 0
            || self.max_websocket_message_bytes == 0
        {
            return Err(Error::InvalidOptions(
                "byte limits must be greater than zero",
            ));
        }
        if !(1..=1024).contains(&self.max_concurrent_requests) {
            return Err(Error::InvalidOptions("request concurrency must be 1–1024"));
        }
        Ok(())
    }
}

/// A fully buffered response, bounded by `max_response_bytes`.
pub struct HttpResponse {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        Ok(serde_json::from_slice(&self.body)?)
    }

    pub fn text(&self) -> Result<&str> {
        std::str::from_utf8(&self.body)
            .map_err(|_| Error::Protocol("response text is not valid UTF-8"))
    }
}

impl fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field("body_bytes", &self.body.len())
            .finish_non_exhaustive()
    }
}

struct SessionCookie {
    header: HeaderValue,
    expires: Instant,
}

struct Inner {
    endpoint: Endpoint,
    options: ConnectionOptions,
    http: reqwest::Client,
    tls: Arc<rustls::ClientConfig>,
    cookie: RwLock<Option<SessionCookie>>,
    auth_operation: Mutex<()>,
    requests: Semaphore,
    probe_status: StatusCode,
}

/// Clones share the connection pool, request permits and memory-only cookie.
/// Dropping the last clone releases them. No password is retained after login.
#[derive(Clone)]
pub struct Session {
    inner: Arc<Inner>,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("endpoint", self.endpoint())
            .field("authenticated", &self.is_authenticated())
            .finish()
    }
}

impl Session {
    /// Probe `/login` with a credential-free HEAD request. Once any HTTP
    /// response is received its protocol is fixed, regardless of status.
    /// Certificate-validation failures never cause a plaintext downgrade.
    pub async fn detect(address: &str, options: &ConnectionOptions) -> Result<Self> {
        options.validate()?;
        let mut endpoint = Endpoint::parse(address)?;
        let config = tls::client_config(
            options.validate_certificates,
            &options.extra_root_certificates,
        )?;
        let tls = Arc::new(config);
        let http = reqwest::Client::builder()
            .use_preconfigured_tls((*tls).clone())
            .http1_only()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .connect_timeout(options.connect_timeout)
            .read_timeout(options.request_timeout)
            .timeout(options.request_timeout)
            .pool_max_idle_per_host(4)
            .pool_idle_timeout(Duration::from_secs(30))
            .user_agent(concat!("winmng-client-core/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let first = probe(&http, &endpoint, options.probe_timeout).await;
        let probe_status = match first {
            Ok(status) => status,
            Err(error)
                if endpoint.uses_protocol_detection()
                    && !(options.validate_certificates && tls::certificate_failure(&error)) =>
            {
                endpoint = endpoint.with_http_protocol();
                probe(&http, &endpoint, options.probe_timeout).await?
            }
            Err(error) => return Err(error.into()),
        };
        Ok(Self {
            inner: Arc::new(Inner {
                endpoint,
                options: options.clone(),
                http,
                tls,
                cookie: RwLock::new(None),
                auth_operation: Mutex::new(()),
                requests: Semaphore::new(options.max_concurrent_requests),
                probe_status,
            }),
        })
    }

    pub async fn connect(address: &str, options: ConnectionOptions) -> Result<Self> {
        Self::detect(address, &options).await
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.inner.endpoint
    }

    pub fn options(&self) -> &ConnectionOptions {
        &self.inner.options
    }

    pub fn probe_status(&self) -> StatusCode {
        self.inner.probe_status
    }

    pub fn is_authenticated(&self) -> bool {
        self.cookie_header().is_some()
    }

    /// Remove credentials from all clones without sending a network request.
    pub fn forget_credentials(&self) {
        *self.inner.cookie.write().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// `confirm` is sent only when explicitly supplied, for first-run setup.
    /// A rejected password does not repeat detection or retry another protocol.
    pub async fn login(&self, password: &str, confirm: Option<&str>) -> Result<()> {
        if password.len() > 4096 || confirm.is_some_and(|value| value.len() > 4096) {
            return Err(Error::RequestTooLarge { limit: 4096 });
        }
        let operation = async {
            let _auth = self.inner.auth_operation.lock().await;
            self.forget_credentials();
            let _permit = self
                .inner
                .requests
                .acquire()
                .await
                .map_err(|_| Error::Protocol("request pool closed"))?;
            let mut form = vec![("password", password)];
            if let Some(confirm) = confirm {
                form.push(("confirm_password", confirm));
            }
            let response = self
                .inner
                .http
                .post(self.endpoint().http_url("/login")?)
                .header(header::ORIGIN, self.endpoint().origin())
                .form(&form)
                .send()
                .await?;
            let status = response.status();
            let cookie = login_cookie(response.headers());
            // Drain only bounded data, and never include the login response in
            // errors: an upstream page could echo the supplied password.
            read_limited(response, self.options().max_response_bytes).await?;
            if !(status.is_success()
                || status == StatusCode::SEE_OTHER
                || status == StatusCode::FOUND)
            {
                return Err(Error::Authentication { status });
            }
            let cookie = cookie.ok_or(Error::Authentication { status })?;
            *self.inner.cookie.write().unwrap_or_else(|e| e.into_inner()) = Some(cookie);
            Ok(())
        };
        deadline(self.options().request_timeout, "Sign-in", operation).await
    }

    pub async fn logout(&self) -> Result<()> {
        let operation = async {
            let _auth = self.inner.auth_operation.lock().await;
            let response = self.perform(Method::POST, "/logout", None, None).await;
            self.forget_credentials();
            let response = response?;
            if response.status.is_success() || response.status.is_redirection() {
                Ok(())
            } else {
                Err(status_error(&response))
            }
        };
        let result = deadline(self.options().request_timeout, "Sign-out", operation).await;
        self.forget_credentials();
        result
    }

    /// Send a raw request. Bodies use `application/octet-stream`; JSON helpers
    /// serialize with an explicit bound and set `application/json` instead.
    /// Redirects are reported as errors and never followed with the cookie.
    pub async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<HttpResponse> {
        self.checked_request(method, path, body, None).await
    }

    pub async fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.request(Method::GET, path, None).await?.json()
    }

    pub async fn post_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &(impl Serialize + ?Sized),
    ) -> Result<T> {
        self.json_request(Method::POST, path, body).await
    }

    pub async fn put_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &(impl Serialize + ?Sized),
    ) -> Result<T> {
        self.json_request(Method::PUT, path, body).await
    }

    pub async fn delete_json<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.request(Method::DELETE, path, None).await?.json()
    }

    async fn json_request<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: &(impl Serialize + ?Sized),
    ) -> Result<T> {
        let body = json_bytes(body, self.options().max_request_bytes)?;
        self.checked_request(method, path, Some(body), Some("application/json"))
            .await?
            .json()
    }

    async fn checked_request(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        content_type: Option<&str>,
    ) -> Result<HttpResponse> {
        let response = deadline(
            self.options().request_timeout,
            "HTTP request",
            self.perform(method, path, body, content_type),
        )
        .await?;
        if !response.status.is_success() {
            return Err(status_error(&response));
        }
        Ok(response)
    }

    async fn perform(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        content_type: Option<&str>,
    ) -> Result<HttpResponse> {
        if body
            .as_ref()
            .is_some_and(|body| body.len() > self.options().max_request_bytes)
        {
            return Err(Error::RequestTooLarge {
                limit: self.options().max_request_bytes as u64,
            });
        }
        let _permit = self
            .inner
            .requests
            .acquire()
            .await
            .map_err(|_| Error::Protocol("request pool closed"))?;
        let mut request = self.authenticated_request(method, path)?;
        if let Some(body) = body {
            request = request
                .header(
                    header::CONTENT_TYPE,
                    content_type.unwrap_or("application/octet-stream"),
                )
                .body(body);
        }
        let response = request.send().await?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED {
            self.forget_credentials();
        }
        let headers = response.headers().clone();
        let body = read_limited(response, self.options().max_response_bytes).await?;
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }

    fn authenticated_request(&self, method: Method, path: &str) -> Result<reqwest::RequestBuilder> {
        let mut request = self
            .inner
            .http
            .request(method, self.endpoint().http_url(path)?)
            .header(header::ORIGIN, self.endpoint().origin());
        if let Some(cookie) = self.cookie_header() {
            request = request.header(header::COOKIE, cookie);
        }
        Ok(request)
    }

    fn cookie_header(&self) -> Option<HeaderValue> {
        self.inner
            .cookie
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|cookie| cookie.expires > Instant::now())
            .map(|cookie| cookie.header.clone())
    }

    /// Stream directly into the supplied writer while retaining the request
    /// permit. The total byte and operation limits include slow sink writes.
    /// A failed transfer may leave partial bytes in the caller-owned writer.
    pub async fn download<W: AsyncWrite + Unpin>(&self, path: &str, writer: &mut W) -> Result<u64> {
        let operation = async {
            let _permit = self
                .inner
                .requests
                .acquire()
                .await
                .map_err(|_| Error::Protocol("request pool closed"))?;
            let mut response = self
                .authenticated_request(Method::GET, path)?
                .timeout(self.options().transfer_timeout)
                .send()
                .await?;
            self.check_stream_status(&mut response).await?;
            let limit = self.options().max_download_bytes;
            if response
                .content_length()
                .is_some_and(|length| length > limit)
            {
                return Err(Error::ResponseTooLarge { limit });
            }
            let mut total = 0u64;
            while let Some(chunk) = response.chunk().await? {
                total = total
                    .checked_add(chunk.len() as u64)
                    .filter(|total| *total <= limit)
                    .ok_or(Error::ResponseTooLarge { limit })?;
                writer.write_all(&chunk).await?;
            }
            writer.flush().await?;
            Ok(total)
        };
        deadline(self.options().transfer_timeout, "Download", operation).await
    }

    async fn check_stream_status(&self, response: &mut reqwest::Response) -> Result<()> {
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        if status == StatusCode::UNAUTHORIZED {
            self.forget_credentials();
        }
        // No need to consume or retain an error document during a file transfer.
        Err(Error::HttpStatus {
            status,
            message: String::new(),
        })
    }

    /// Upload one local regular file through the server's real multipart route.
    pub async fn upload(
        &self,
        remote_directory: &str,
        local_path: impl AsRef<Path>,
    ) -> Result<serde_json::Value> {
        let path = local_path.as_ref();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(Error::Protocol("upload filename must be UTF-8"))?
            .to_owned();
        let file = tokio::fs::File::open(path).await?;
        let metadata = file.metadata().await?;
        if !metadata.is_file() {
            return Err(Error::Protocol("upload source is not a regular file"));
        }
        self.upload_reader(remote_directory, &name, file, metadata.len())
            .await
    }

    pub async fn upload_bytes(
        &self,
        remote_directory: &str,
        filename: &str,
        bytes: Vec<u8>,
    ) -> Result<serde_json::Value> {
        let length = bytes.len() as u64;
        self.upload_reader(remote_directory, filename, io::Cursor::new(bytes), length)
            .await
    }

    /// The reader is streamed with a known length and never buffered as a file
    /// in this crate. This also supports Android content-provider readers.
    pub async fn upload_reader<R>(
        &self,
        remote_directory: &str,
        filename: &str,
        reader: R,
        length: u64,
    ) -> Result<serde_json::Value>
    where
        R: AsyncRead + Send + Sync + Unpin + 'static,
    {
        if remote_directory.len() > 32 * 1024 || remote_directory.contains('\0') {
            return Err(Error::Protocol("invalid remote directory"));
        }
        let fields = [("path", remote_directory)];
        self.upload_multipart(
            "/api/files/upload",
            &fields,
            "files",
            filename,
            reader,
            length,
        )
        .await
    }

    /// Upload one multipart form with a single streamed file to a fixed API
    /// route. Used by module package/file endpoints that accept `file` plus
    /// small text fields such as `id` and `path`.
    pub async fn upload_fields<R>(
        &self,
        endpoint: &str,
        fields: &[(&str, &str)],
        file_field: &str,
        filename: &str,
        reader: R,
        length: u64,
    ) -> Result<serde_json::Value>
    where
        R: AsyncRead + Send + Sync + Unpin + 'static,
    {
        if !endpoint.starts_with('/')
            || endpoint.len() > 512
            || endpoint.contains(['\0', ' ', '?', '#'])
        {
            return Err(Error::Protocol("invalid upload endpoint"));
        }
        if fields.len() > 16 || file_field.is_empty() || file_field.len() > 64 {
            return Err(Error::Protocol("invalid upload form"));
        }
        let mut total = 0usize;
        for (name, value) in fields {
            if name.is_empty() || name.len() > 64 || value.len() > 32 * 1024 || value.contains('\0')
            {
                return Err(Error::Protocol("invalid upload field"));
            }
            total = total.saturating_add(value.len());
        }
        if total > 64 * 1024 {
            return Err(Error::Protocol("upload fields are too large"));
        }
        self.upload_multipart(endpoint, fields, file_field, filename, reader, length)
            .await
    }

    async fn upload_multipart<R>(
        &self,
        endpoint: &str,
        fields: &[(&str, &str)],
        file_field: &str,
        filename: &str,
        reader: R,
        length: u64,
    ) -> Result<serde_json::Value>
    where
        R: AsyncRead + Send + Sync + Unpin + 'static,
    {
        if length > self.options().max_upload_bytes {
            return Err(Error::RequestTooLarge {
                limit: self.options().max_upload_bytes,
            });
        }
        if filename.is_empty()
            || matches!(filename, "." | "..")
            || filename.contains(['/', '\0', '\r', '\n'])
        {
            return Err(Error::Protocol("invalid upload filename"));
        }
        let operation = async {
            let _permit = self
                .inner
                .requests
                .acquire()
                .await
                .map_err(|_| Error::Protocol("request pool closed"))?;
            let stream = ReaderStream::with_capacity(reader.take(length), 32 * 1024);
            let part = Part::stream_with_length(reqwest::Body::wrap_stream(stream), length)
                .file_name(filename.to_owned())
                .mime_str("application/octet-stream")?;
            let mut form = Form::new();
            for (name, value) in fields {
                form = form.text((*name).to_owned(), (*value).to_owned());
            }
            let form = form.part(file_field.to_owned(), part);
            let response = self
                .authenticated_request(Method::POST, endpoint)?
                .timeout(self.options().transfer_timeout)
                .multipart(form)
                .send()
                .await?;
            let status = response.status();
            if status == StatusCode::UNAUTHORIZED {
                self.forget_credentials();
            }
            let headers = response.headers().clone();
            let body = read_limited(response, self.options().max_response_bytes).await?;
            let response = HttpResponse {
                status,
                headers,
                body,
            };
            if !status.is_success() {
                return Err(status_error(&response));
            }
            response.json()
        };
        deadline(self.options().transfer_timeout, "Upload", operation).await
    }

    /// Return the tungstenite stream itself; its owner controls reads, writes,
    /// close and lifetime. No background reader or reconnect task is spawned.
    pub async fn connect_ws(&self, path: &str) -> Result<WebSocket> {
        let operation = async {
            let _permit = self
                .inner
                .requests
                .acquire()
                .await
                .map_err(|_| Error::Protocol("request pool closed"))?;
            let cookie = self.cookie_header().ok_or(Error::NotAuthenticated)?;
            let url = self.endpoint().websocket_url(path)?;
            let mut request = url.as_str().into_client_request()?;
            request.headers_mut().insert(header::COOKIE, cookie);
            request.headers_mut().insert(
                header::ORIGIN,
                HeaderValue::from_str(&self.endpoint().origin())
                    .map_err(|_| Error::Protocol("invalid endpoint origin"))?,
            );
            let config = WebSocketConfig::default()
                .read_buffer_size(16 * 1024)
                .write_buffer_size(0)
                .max_write_buffer_size(128 * 1024)
                .max_frame_size(Some(self.options().max_websocket_message_bytes))
                .max_message_size(Some(self.options().max_websocket_message_bytes));
            match connect_async_tls_with_config(
                request,
                Some(config),
                true,
                Some(Connector::Rustls(self.inner.tls.clone())),
            )
            .await
            {
                Ok((socket, _)) => Ok(socket),
                Err(error) => {
                    if matches!(&error, tokio_tungstenite::tungstenite::Error::Http(response) if response.status() == StatusCode::UNAUTHORIZED)
                    {
                        self.forget_credentials();
                    }
                    Err(error.into())
                }
            }
        };
        deadline(
            self.options().connect_timeout,
            "WebSocket handshake",
            operation,
        )
        .await
    }

    pub async fn websocket(&self, path: &str) -> Result<WebSocket> {
        self.connect_ws(path).await
    }
}

async fn probe(
    client: &reqwest::Client,
    endpoint: &Endpoint,
    timeout: Duration,
) -> std::result::Result<StatusCode, reqwest::Error> {
    // Endpoint parsing guarantees this fixed path is valid.
    let url = endpoint.http_url("/login").expect("fixed login route");
    Ok(client.head(url).timeout(timeout).send().await?.status())
}

pub(crate) async fn deadline<T>(
    duration: Duration,
    operation: &'static str,
    future: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    tokio::time::timeout(duration, future)
        .await
        .map_err(|_| Error::Timeout(operation))?
}

async fn read_limited(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(Error::ResponseTooLarge {
            limit: limit as u64,
        });
    }
    let capacity = response
        .content_length()
        .unwrap_or(0)
        .min(limit as u64)
        .min(64 * 1024) as usize;
    let mut bytes = Vec::with_capacity(capacity);
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > limit.saturating_sub(bytes.len()) {
            return Err(Error::ResponseTooLarge {
                limit: limit as u64,
            });
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn login_cookie(headers: &HeaderMap) -> Option<SessionCookie> {
    for header in headers.get_all(header::SET_COOKIE) {
        let Ok(cookie) = header.to_str() else {
            continue;
        };
        let mut parts = cookie.split(';').map(str::trim);
        let Some(value) = parts
            .next()
            .and_then(|part| part.strip_prefix("winmng_session="))
        else {
            continue;
        };
        if value.is_empty()
            || value.len() > 4096
            || !value.bytes().all(
                |byte| matches!(byte, 0x21 | 0x23..=0x2b | 0x2d..=0x3a | 0x3c..=0x5b | 0x5d..=0x7e),
            )
        {
            continue;
        }
        let mut ttl = Duration::from_secs(12 * 60 * 60);
        for attribute in parts {
            if let Some((key, value)) = attribute.split_once('=')
                && key.eq_ignore_ascii_case("max-age")
            {
                let seconds = value.parse::<i64>().ok()?;
                if seconds <= 0 {
                    return None;
                }
                ttl = ttl.min(Duration::from_secs(seconds as u64));
            }
        }
        let mut header = HeaderValue::from_str(&format!("winmng_session={value}")).ok()?;
        header.set_sensitive(true);
        return Some(SessionCookie {
            header,
            expires: Instant::now() + ttl,
        });
    }
    None
}

fn status_error(response: &HttpResponse) -> Error {
    let message = serde_json::from_slice::<serde_json::Value>(&response.body)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .or_else(|| value.get("message"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default()
        .chars()
        .filter(|character| !character.is_control())
        .take(512)
        .collect();
    Error::HttpStatus {
        status: response.status,
        message,
    }
}

pub(crate) fn json_bytes(value: &(impl Serialize + ?Sized), limit: usize) -> Result<Vec<u8>> {
    struct BoundedWriter {
        bytes: Vec<u8>,
        limit: usize,
        exceeded: bool,
    }
    impl Write for BoundedWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
                self.exceeded = true;
                return Err(io::Error::other("JSON request size limit"));
            }
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut writer = BoundedWriter {
        bytes: Vec::new(),
        limit,
        exceeded: false,
    };
    let result = serde_json::to_writer(&mut writer, value);
    if writer.exceeded {
        return Err(Error::RequestTooLarge {
            limit: limit as u64,
        });
    }
    result?;
    Ok(writer.bytes)
}
