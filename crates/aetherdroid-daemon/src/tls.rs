//! Built-in self-signed ECDSA P-256 TLS with SHA-256 certificate pinning for local Wi-Fi AetherLink (DEF-LINK-002).
//!
//! Eliminates the need for an external reverse proxy when streaming over local Wi-Fi:
//! - Generates or reloads a persistent self-signed certificate in `<data_dir>/tls/`
//! - Protects the private key with owner-only NTFS/POSIX permissions (`write_owner_only_secret`)
//! - Exposes the certificate's SHA-256 fingerprint for TOFU / pairing pinning in AetherLink Android

use anyhow::{Context, Result};
use axum::Router;
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use rcgen::{CertificateParams, KeyPair, SanType};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use sha2::{Digest, Sha256};
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};
use std::path::Path;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tower::Service;

pub struct TlsIdentity {
    pub acceptor: TlsAcceptor,
    pub fingerprint_sha256: String,
    #[cfg_attr(not(test), allow(dead_code))]
    pub cert_der: Vec<u8>,
}

fn detect_local_san_ips() -> Vec<IpAddr> {
    let mut ips = vec![
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ];
    // Probe default outbound interface IP without sending any packets (UDP connect is local-only).
    for probe in ["192.0.2.1:80", "100.64.0.1:80"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(probe).is_ok() {
                if let Ok(local) = sock.local_addr() {
                    let ip = local.ip();
                    if !ips.contains(&ip) {
                        ips.push(ip);
                    }
                }
            }
        }
    }
    ips
}

fn compute_sha256_hex(der: &[u8]) -> String {
    hex::encode(Sha256::digest(der))
}

impl TlsIdentity {
    /// Load persisted DER cert/key from `tls_dir`, or generate a new ECDSA P-256 identity.
    /// Holds a pinned non-reparse directory handle (`ReparseSafeDir`, omitting `FILE_SHARE_DELETE`)
    /// across the entire reload/create flow and verifies child file handles resolve strictly inside
    /// that pinned directory with owner-only protected DACL enforced BEFORE reading secret bytes (P1-03).
    pub fn load_or_create(tls_dir: &Path) -> Result<Self> {
        fs::create_dir_all(tls_dir)
            .with_context(|| format!("create TLS directory {}", tls_dir.display()))?;
        let dir_guard = aetherdroid_security::open_reparse_safe_dir(tls_dir)
            .map_err(|e| anyhow::anyhow!("open pinned TLS directory {}: {e}", tls_dir.display()))?;
        let cert_path = dir_guard.child_path("server.cert.der")?;
        let key_path = dir_guard.child_path("server.key.hex")?;

        let cert_exists = fs::symlink_metadata(&cert_path).is_ok();
        let key_exists = fs::symlink_metadata(&key_path).is_ok();

        let (cert_der, key_der): (Vec<u8>, Vec<u8>) = if cert_exists && key_exists {
            let cert = dir_guard
                .read_reparse_safe_bytes("server.cert.der")
                .map_err(|e| anyhow::anyhow!("read TLS cert via pinned dir handle: {e}"))?;
            let hex_str = dir_guard
                .read_owner_only_secret("server.key.hex")
                .map_err(|e| anyhow::anyhow!("read hardened TLS key via pinned dir handle: {e}"))?;
            let key = hex::decode(hex_str.trim()).context("decode persisted TLS private key")?;
            (cert, key)
        } else if cert_exists || key_exists {
            anyhow::bail!(
                "incomplete TLS identity in {} (only one of cert/key exists); refusing partial reload",
                tls_dir.display()
            );
        } else {
            let mut params = CertificateParams::new(vec!["localhost".to_string()])?;
            for ip in detect_local_san_ips() {
                params.subject_alt_names.push(SanType::IpAddress(ip));
            }
            let kp = KeyPair::generate()?;
            let cert = params.self_signed(&kp)?;
            let cert_bytes = cert.der().to_vec();
            let key_bytes = kp.serialize_der();

            fs::write(&cert_path, &cert_bytes)?;
            aetherdroid_security::write_owner_only_secret(&key_path, &hex::encode(&key_bytes))
                .map_err(|e| anyhow::anyhow!("write owner-only TLS key: {e}"))?;
            (cert_bytes, key_bytes)
        };
        drop(dir_guard);

        let fingerprint_sha256 = compute_sha256_hex(&cert_der);
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let server_cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(cert_der.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_der)),
            )?;
        let acceptor = TlsAcceptor::from(Arc::new(server_cfg));
        Ok(Self {
            acceptor,
            fingerprint_sha256,
            cert_der,
        })
    }
}

/// Incoming HTTP request-body wrapper enforcing a hard per-request read deadline so stalled
/// request bodies (e.g., slowloris POSTs against `/api/v1/link/complete`) cannot pin HTTPS
/// connection permits indefinitely, while leaving long-lived outgoing response streams unaffected (P1-01).
struct DeadlineBody {
    inner: Incoming,
    sleep: std::pin::Pin<Box<tokio::time::Sleep>>,
}

impl DeadlineBody {
    fn new(inner: Incoming, timeout: std::time::Duration) -> Self {
        Self {
            inner,
            sleep: Box::pin(tokio::time::sleep(timeout)),
        }
    }
}

impl hyper::body::Body for DeadlineBody {
    type Data = bytes::Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<std::result::Result<hyper::body::Frame<Self::Data>, Self::Error>>>
    {
        use std::future::Future;
        if self.sleep.as_mut().poll(cx).is_ready() {
            return std::task::Poll::Ready(Some(Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "HTTP request body read deadline exceeded",
            ))));
        }
        match std::pin::Pin::new(&mut self.inner).poll_frame(cx) {
            std::task::Poll::Ready(Some(Ok(frame))) => std::task::Poll::Ready(Some(Ok(frame))),
            std::task::Poll::Ready(Some(Err(e))) => {
                std::task::Poll::Ready(Some(Err(std::io::Error::other(e.to_string()))))
            }
            std::task::Poll::Ready(None) => std::task::Poll::Ready(None),
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.inner.size_hint()
    }
}

/// Serve an Axum router over TLS (`tokio-rustls` + `hyper::server::conn::http1`) with bounded
/// handshake & connection concurrency and strict header + request-body read deadlines to prevent
/// slowloris or incomplete-request connection exhaustion while keeping long-running response
/// streams alive (P1-01 / P1-10).
pub async fn serve_https(listener: TcpListener, acceptor: TlsAcceptor, app: Router) {
    serve_https_with_timeouts(
        listener,
        acceptor,
        app,
        std::time::Duration::from_secs(5),
        std::time::Duration::from_secs(10),
        std::time::Duration::from_secs(10),
    )
    .await;
}

pub async fn serve_https_with_timeouts(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    app: Router,
    handshake_timeout: std::time::Duration,
    header_read_timeout: std::time::Duration,
    body_read_timeout: std::time::Duration,
) {
    const MAX_CONCURRENT_HANDSHAKES: usize = 32;
    const MAX_CONCURRENT_CONNS: usize = 128;

    let handshake_limit = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_HANDSHAKES));
    let conn_limit = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_CONNS));

    loop {
        let Ok(conn_permit) = conn_limit.clone().acquire_owned().await else {
            break;
        };
        let Ok((stream, _peer)) = listener.accept().await else {
            drop(conn_permit);
            continue;
        };
        let acceptor = acceptor.clone();
        let router = app.clone();
        let hs_limit = handshake_limit.clone();
        tokio::spawn(async move {
            let _conn_permit = conn_permit;
            let Ok(hs_permit) = hs_limit.acquire_owned().await else {
                return;
            };
            let hs_res = tokio::time::timeout(handshake_timeout, acceptor.accept(stream)).await;
            drop(hs_permit);
            let Ok(Ok(tls_stream)) = hs_res else {
                return;
            };
            let io = TokioIo::new(tls_stream);
            let hyper_svc = hyper::service::service_fn(move |req: hyper::Request<Incoming>| {
                let mut svc = router.clone();
                async move {
                    let req =
                        req.map(|b| axum::body::Body::new(DeadlineBody::new(b, body_read_timeout)));
                    svc.call(req).await
                }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .timer(hyper_util::rt::TokioTimer::new())
                .header_read_timeout(header_read_timeout)
                .keep_alive(false)
                .serve_connection(io, hyper_svc)
                .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::{get, post};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn tls_identity_persists_fingerprint_and_completes_tls_handshake() {
        let dir = tempfile::tempdir().unwrap();
        let id1 = TlsIdentity::load_or_create(dir.path()).unwrap();
        assert_eq!(id1.fingerprint_sha256.len(), 64);
        let id2 = TlsIdentity::load_or_create(dir.path()).unwrap();
        assert_eq!(id1.fingerprint_sha256, id2.fingerprint_sha256);

        let app = Router::new()
            .route("/ping", get(|| async { "pong" }))
            .route(
                "/echo",
                post(|body: bytes::Bytes| async move { format!("len={}", body.len()) }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(serve_https_with_timeouts(
            listener,
            id1.acceptor,
            app,
            std::time::Duration::from_secs(3),
            std::time::Duration::from_secs(2),
            std::time::Duration::from_millis(400),
        ));

        // Client trusts ONLY the pinned cert (exact SHA-256 verification)
        let mut root_store = rustls::RootCertStore::empty();
        root_store
            .add(CertificateDer::from(id1.cert_der.clone()))
            .unwrap();
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let client_cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(root_store)
            .with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(client_cfg));
        let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        let server_name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
        let mut tls = connector.connect(server_name.clone(), tcp).await.unwrap();
        tls.write_all(b"GET /ping HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut resp = String::new();
        tls.read_to_string(&mut resp).await.unwrap();
        assert!(resp.contains("200 OK"), "unexpected HTTPS response: {resp}");
        assert!(resp.ends_with("pong"), "unexpected HTTPS body: {resp}");

        // P1-01 regression: incomplete POST body MUST abort at body_read_timeout rather than hanging forever.
        let tcp2 = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut tls2 = connector.connect(server_name, tcp2).await.unwrap();
        tls2.write_all(
            b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 512\r\nConnection: close\r\n\r\npartial",
        )
        .await
        .unwrap();
        let mut stalled_resp = String::new();
        let read_res = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            tls2.read_to_string(&mut stalled_resp),
        )
        .await;
        assert!(
            read_res.is_ok(),
            "stalled HTTPS request body must be closed promptly by body deadline"
        );
        assert!(
            !stalled_resp.contains("200 OK"),
            "incomplete stalled POST must not return 200 OK: {stalled_resp}"
        );
        server.abort();
    }
}
