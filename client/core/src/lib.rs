//! UI-independent WinMNG client. Nothing in this crate writes credentials to disk.
//!
//! [`Client::detect`] probes without credentials before selecting a protocol.
//! Bare addresses try HTTPS first, then HTTP if the HTTPS transport fails.
//! Explicit schemes stay fixed. An HTTP response, including an authentication
//! error, establishes the protocol and never causes a downgrade.
//!
//! ```no_run
//! # async fn example() -> winmng_client_core::Result<()> {
//! use winmng_client_core::{Client, ConnectionOptions};
//! let client = Client::detect("127.0.0.1:8765", &ConnectionOptions::default()).await?;
//! client.login("password supplied by the user", None).await?;
//! let metrics: serde_json::Value = client.get_json("/api/resource_manager").await?;
//! # Ok(())
//! # }
//! ```

mod endpoint;
mod error;
mod session;
mod tls;

pub mod remote;
pub mod terminal;

pub use endpoint::{DEFAULT_MANAGER_PORT, Endpoint};
pub use error::{Error, Result};
pub use reqwest::{Method, StatusCode, header};
pub use session::{ConnectionOptions, HttpResponse, Session, WebSocket};
pub use tokio_tungstenite::tungstenite;
pub use url::Url;

/// The connection, HTTP, authentication and WebSocket client.
pub type Client = Session;
/// An alternative spelling for connection settings.
pub type ClientOptions = ConnectionOptions;
