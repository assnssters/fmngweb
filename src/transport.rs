//! HTTP/HTTPS listeners share the same embedded routes and WebSocket upgrades.
use axum::{Extension, Router, extract::ConnectInfo};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use std::{
    future::Future,
    io::{self, Read},
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpListener,
    sync::{Semaphore, watch},
    task::JoinSet,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        self,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
};

pub type TlsConfig = Arc<rustls::ServerConfig>;
const PEM_LIMIT: u64 = 1024 * 1024;

fn read_pem(root: &Path, name: &str) -> io::Result<Vec<u8>> {
    let path = root.join(name);
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(PEM_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > PEM_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "TLS PEM file exceeds 1 MiB",
        ));
    }
    Ok(bytes)
}

pub fn load_tls(root: &Path, http: &crate::config::HttpConfig) -> io::Result<Option<TlsConfig>> {
    http.validate()?;
    if http.protocol == "http" {
        return Ok(None);
    }
    let certificates = read_pem(root, http.cert_path.as_deref().unwrap()).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("Cannot read TLS certificate: {error}"),
        )
    })?;
    let key = read_pem(root, http.key_path.as_deref().unwrap()).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("Cannot read TLS private key: {error}"),
        )
    })?;
    let certificates = CertificateDer::pem_slice_iter(&certificates)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid TLS certificate PEM"))?;
    if certificates.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "TLS certificate PEM contains no certificates",
        ));
    }
    let key = PrivateKeyDer::from_pem_slice(&key).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid TLS private key PEM (unencrypted PKCS#8, RSA or EC required)",
        )
    })?;
    // Reuse the ring provider already linked by both outbound TLS clients;
    // enabling the alternative provider would add a second crypto toolchain.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let mut server = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(io::Error::other)?
        .with_no_client_auth()
        .with_single_cert(certificates, key)
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "TLS certificate/private key are invalid or do not match",
            )
        })?;
    server.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Some(Arc::new(server)))
}

async fn connection<I>(io: I, app: Router, mut stop: watch::Receiver<bool>)
where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut builder = hyper::server::conn::http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(15))
        .max_buf_size(64 * 1024);
    let connection = builder
        .serve_connection(TokioIo::new(io), TowerToHyperService::new(app))
        .with_upgrades();
    tokio::pin!(connection);
    tokio::select! {
        _ = &mut connection => {},
        _ = stop.changed() => {
            connection.as_mut().graceful_shutdown();
            let _ = tokio::time::timeout(Duration::from_secs(5), &mut connection).await;
        }
    }
}

pub async fn serve<F>(
    listener: TcpListener,
    app: Router,
    tls: Option<TlsConfig>,
    shutdown: F,
) -> io::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    let acceptor = tls.map(TlsAcceptor::from);
    let permits = Arc::new(Semaphore::new(256));
    let (stop, stopped) = watch::channel(false);
    let mut connections = JoinSet::new();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            Some(_) = connections.join_next(), if !connections.is_empty() => {},
            accepted = listener.accept() => {
                let (socket, peer) = match accepted {
                    Ok(accepted) => accepted,
                    // A transient accept error (EMFILE, ECONNABORTED, ...) must
                    // not take the whole server down; back off and retry.
                    Err(error) => {
                        crate::logging::error(format!("[Server] accept failed: {error}"));
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                };
                let Ok(permit) = permits.clone().try_acquire_owned() else { continue; };
                let _ = socket.set_nodelay(true);
                let app = app.clone().layer(Extension(ConnectInfo(peer)));
                let acceptor = acceptor.clone();
                let stopped = stopped.clone();
                connections.spawn(async move {
                    let _permit = permit;
                    if let Some(acceptor) = acceptor {
                        match tokio::time::timeout(Duration::from_secs(8), acceptor.accept(socket)).await {
                            Ok(Ok(socket)) => connection(socket, app, stopped).await,
                            // A failed TLS handshake is per-connection, not fatal.
                            Ok(Err(error)) => crate::logging::error(format!("[Server] TLS handshake failed: {error}")),
                            Err(_) => crate::logging::error("[Server] TLS handshake timed out"),
                        }
                    } else {
                        connection(socket, app, stopped).await;
                    }
                });
            }
        }
    }
    let _ = stop.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), async {
        while connections.join_next().await.is_some() {}
    })
    .await;
    connections.abort_all();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_never_requires_certificate_files() {
        assert!(
            load_tls(
                Path::new("/nonexistent"),
                &crate::config::HttpConfig::default()
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn https_rejects_absent_or_malformed_certificate_before_serving() {
        let root = std::env::temp_dir().join(format!("winmng-tls-{}", crate::random_id()));
        std::fs::create_dir_all(&root).unwrap();
        let http = crate::config::HttpConfig {
            protocol: "https".into(),
            cert_path: Some("cert.pem".into()),
            key_path: Some("key.pem".into()),
        };
        assert!(load_tls(&root, &http).is_err());
        std::fs::write(root.join("cert.pem"), "invalid certificate").unwrap();
        std::fs::write(root.join("key.pem"), "invalid private key").unwrap();
        assert!(load_tls(&root, &http).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
