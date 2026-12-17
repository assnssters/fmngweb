use std::{fmt, net::Ipv6Addr, str::FromStr};

use url::Url;

use crate::{Error, Result};

pub const DEFAULT_MANAGER_PORT: u16 = 8765;

/// A normalized manager root or relay `/winmng/{id}/web/` root.
///
/// Parsing a bare address chooses HTTPS provisionally. Use [`crate::Client::detect`]
/// to probe and obtain the endpoint with the actual selected protocol.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Endpoint {
    base: Url,
    websocket_base: Url,
    automatic_protocol: bool,
}

impl Endpoint {
    pub fn parse(address: &str) -> Result<Self> {
        let address = address.trim();
        if address.is_empty()
            || address.len() > 4096
            || address.chars().any(char::is_control)
            || address.contains('\\')
        {
            return Err(Error::InvalidEndpoint("empty or malformed address".into()));
        }
        let explicit = address.contains("://");
        let mut base = if explicit {
            Url::parse(address).map_err(|_| Error::InvalidEndpoint("malformed URL".into()))?
        } else {
            let (authority, path) = address.split_once('/').unwrap_or((address, ""));
            let authority = if authority.parse::<Ipv6Addr>().is_ok() {
                format!("[{authority}]:{DEFAULT_MANAGER_PORT}")
            } else if authority.starts_with('[') {
                let end = authority.find(']').ok_or_else(|| {
                    Error::InvalidEndpoint("IPv6 address is missing its closing bracket".into())
                })?;
                if authority[end + 1..].is_empty() {
                    format!("{authority}:{DEFAULT_MANAGER_PORT}")
                } else {
                    authority.to_string()
                }
            } else if !authority.contains(':') {
                format!("{authority}:{DEFAULT_MANAGER_PORT}")
            } else {
                authority.to_string()
            };
            Url::parse(&format!("https://{authority}/{path}"))
                .map_err(|_| Error::InvalidEndpoint("malformed host or port".into()))?
        };
        if !matches!(base.scheme(), "http" | "https") {
            return Err(Error::InvalidEndpoint("use http:// or https://".into()));
        }
        if base.host_str().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
            || base.port() == Some(0)
        {
            return Err(Error::InvalidEndpoint(
                "a host is required; credentials, queries, fragments and port zero are not allowed"
                    .into(),
            ));
        }
        let path = base.path().trim_end_matches('/');
        let ws_path = if path.is_empty() {
            "/".to_owned()
        } else {
            let parts: Vec<_> = path.split('/').collect();
            if parts.len() != 4
                || parts[1] != "winmng"
                || parts[2].is_empty()
                || parts[3] != "web"
                || !safe_path_segment(parts[2])
            {
                return Err(Error::InvalidEndpoint(
                    "use a manager root or /winmng/{id}/web/ relay URL".into(),
                ));
            }
            format!("/winmng/{}/wsp/", parts[2])
        };
        let http_path = format!("{path}/");
        base.set_path(&http_path);
        let mut websocket_base = base.clone();
        websocket_base
            .set_scheme(if base.scheme() == "https" {
                "wss"
            } else {
                "ws"
            })
            .map_err(|_| Error::InvalidEndpoint("unsupported scheme".into()))?;
        websocket_base.set_path(&ws_path);
        Ok(Self {
            base,
            websocket_base,
            automatic_protocol: !explicit,
        })
    }

    pub fn base_url(&self) -> &Url {
        &self.base
    }

    pub fn origin(&self) -> String {
        self.base.origin().ascii_serialization()
    }

    pub fn is_https(&self) -> bool {
        self.base.scheme() == "https"
    }

    pub fn uses_protocol_detection(&self) -> bool {
        self.automatic_protocol
    }

    /// Resolve a server route such as `/api/files/list`, preserving relay scope.
    /// Query values should be encoded using [`url::form_urlencoded`].
    pub fn http_url(&self, path: &str) -> Result<Url> {
        scoped_url(&self.base, path)
    }

    /// Resolve an original manager route such as `/ws/shell?sid=...`.
    pub fn websocket_url(&self, path: &str) -> Result<Url> {
        if !path.trim_start_matches('/').starts_with("ws/") {
            return Err(Error::InvalidPath);
        }
        scoped_url(&self.websocket_base, path)
    }

    pub fn ws_url(&self, path: &str) -> Result<Url> {
        self.websocket_url(path)
    }

    pub(crate) fn with_http_protocol(mut self) -> Self {
        // Both URLs were constructed as special HTTP/WS URLs above.
        self.base.set_scheme("http").expect("HTTP URL");
        self.websocket_base.set_scheme("ws").expect("WebSocket URL");
        self
    }
}

fn safe_path_segment(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    !matches!(lower.as_str(), "." | "..")
        && !lower.contains(['\\', ':'])
        && !lower.contains("%2e")
        && !lower.contains("%2f")
        && !lower.contains("%5c")
        && !lower.contains("%00")
}

fn scoped_url(base: &Url, path: &str) -> Result<Url> {
    if path.starts_with("//")
        || path.contains(['\\', '#'])
        || path.chars().any(char::is_control)
        || path.len() > 128 * 1024
    {
        return Err(Error::InvalidPath);
    }
    let relative = path.strip_prefix('/').unwrap_or(path);
    if relative
        .split('?')
        .next()
        .unwrap_or_default()
        .split('/')
        .any(|segment| !safe_path_segment(segment))
    {
        return Err(Error::InvalidPath);
    }
    let url = base.join(relative).map_err(|_| Error::InvalidPath)?;
    if url.origin() != base.origin() || !url.path().starts_with(base.path()) {
        return Err(Error::InvalidPath);
    }
    Ok(url)
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.base.fmt(f)
    }
}

impl FromStr for Endpoint {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        Self::parse(s)
    }
}
