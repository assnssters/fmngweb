use std::{error::Error as StdError, fmt, io};

use reqwest::StatusCode;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    InvalidEndpoint(String),
    InvalidOptions(&'static str),
    InvalidPath,
    Http(reqwest::Error),
    WebSocket(Box<tokio_tungstenite::tungstenite::Error>),
    Io(io::Error),
    Json(serde_json::Error),
    Tls(rustls::Error),
    Timeout(&'static str),
    ResponseTooLarge { limit: u64 },
    RequestTooLarge { limit: u64 },
    HttpStatus { status: StatusCode, message: String },
    Authentication { status: StatusCode },
    NotAuthenticated,
    Protocol(&'static str),
}

impl Error {
    pub fn status(&self) -> Option<StatusCode> {
        match self {
            Self::HttpStatus { status, .. } | Self::Authentication { status } => Some(*status),
            Self::Http(error) => error.status(),
            Self::WebSocket(error) => match error.as_ref() {
                tokio_tungstenite::tungstenite::Error::Http(response) => Some(response.status()),
                _ => None,
            },
            Self::NotAuthenticated => Some(StatusCode::UNAUTHORIZED),
            _ => None,
        }
    }

    pub fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout(_)) || matches!(self, Self::Http(error) if error.is_timeout())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidEndpoint(message) => write!(f, "Invalid server address: {message}"),
            Self::InvalidOptions(message) => write!(f, "Invalid connection options: {message}"),
            Self::InvalidPath => f.write_str("Request path must stay within this server endpoint"),
            Self::Http(error) => write!(f, "HTTP connection failed: {error}"),
            Self::WebSocket(_) => f.write_str("WebSocket connection failed"),
            Self::Io(error) => write!(f, "I/O failed: {error}"),
            Self::Json(error) => write!(f, "Invalid JSON: {error}"),
            Self::Tls(error) => write!(f, "TLS configuration failed: {error}"),
            Self::Timeout(operation) => write!(f, "{operation} timed out"),
            Self::ResponseTooLarge { limit } => write!(f, "Response exceeds {limit} bytes"),
            Self::RequestTooLarge { limit } => write!(f, "Request exceeds {limit} bytes"),
            Self::HttpStatus { status, message } if !message.is_empty() => {
                write!(f, "Server returned {}: {message}", status.as_u16())
            }
            Self::HttpStatus { status, .. } => write!(f, "Server returned {}", status.as_u16()),
            Self::Authentication { status } if status.is_success() => {
                f.write_str("Sign-in failed; check the password or first-run confirmation")
            }
            Self::Authentication { status } => {
                write!(f, "Sign-in failed (HTTP {})", status.as_u16())
            }
            Self::NotAuthenticated => f.write_str("Sign in to the server first"),
            Self::Protocol(message) => write!(f, "Invalid server protocol: {message}"),
        }
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Http(error) => Some(error),
            Self::WebSocket(error) => Some(error.as_ref()),
            Self::Io(error) => Some(error),
            Self::Json(error) => Some(error),
            Self::Tls(error) => Some(error),
            _ => None,
        }
    }
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        // Queries can contain filenames and terminal controller nonces.
        Self::Http(error.without_url())
    }
}

impl From<tokio_tungstenite::tungstenite::Error> for Error {
    fn from(error: tokio_tungstenite::tungstenite::Error) -> Self {
        Self::WebSocket(Box::new(error))
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

impl From<rustls::Error> for Error {
    fn from(error: rustls::Error) -> Self {
        Self::Tls(error)
    }
}
