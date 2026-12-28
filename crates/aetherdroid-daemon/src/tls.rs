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

/// Write the TLS private key using pre-write owner-only permissions (`harden_secret_file_permissions`)
/// matching `ApiAuthToken::load_or_create` so key bytes are never exposed on disk.
fn write_owner_only_key(path: &Path, secret: &str) -> Result<()> {
    use std::io::Write;
    let nonce: [u8; 8] = rand::random();
    let tmp = path.with_extension(format!("key.{}.tmp", hex::encode(nonce)));
    {
        #[cfg(unix)]
        let mut f = {
            use std::os::unix::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?
        };
        #[cfg(not(unix))]
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        if let Err(e) = aetherdroid_security::harden_secret_file_permissions(&tmp) {
            drop(f);
            let _ = fs::remove_file(&tmp);
            anyhow::bail!("harden temp TLS key ACL: {e}");
        }
        if let Err(e) = f
            .write_all(secret.as_bytes())
            .and_then(|_| f.flush())
            .and_then(|_| f.sync_all())
        {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    aetherdroid_security::harden_secret_file_permissions(path)
        .map_err(|e| anyhow::anyhow!("harden TLS key ACL: {e}"))?;
    Ok(())
}

fn reject_symlink_or_reparse(path: &Path, expect_dir: bool) -> Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if meta.file_type().is_symlink() {
        anyhow::bail!("refusing symlink TLS path: {}", path.display());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            anyhow::bail!("refusing reparse-point TLS path: {}", path.display());
        }
    }
    if expect_dir {
        if !meta.is_dir() {
            anyhow::bail!("TLS path is not a directory: {}", path.display());
        }
    } else if !meta.is_file() {
        anyhow::bail!("TLS path is not a regular file: {}", path.display());
    }
    Ok(())
}

fn harden_tls_directory_permissions(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // R2-P1-01: Directories on Unix MUST keep owner execute bit (0o700) so non-root
        // processes can traverse and create/reload cert & key files inside `tls_dir`.
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("set 0700 permissions on TLS directory {}", dir.display()))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        aetherdroid_security::harden_secret_file_permissions(dir)
            .map_err(|e| anyhow::anyhow!("harden TLS directory ACL: {e}"))
    }
}

impl TlsIdentity {
    /// Load persisted DER cert/key from `tls_dir`, or generate a new ECDSA P-256 identity.
    pub fn load_or_create(tls_dir: &Path) -> Result<Self> {
        reject_symlink_or_reparse(tls_dir, true)?;
        fs::create_dir_all(tls_dir)
            .with_context(|| format!("create TLS directory {}", tls_dir.display()))?;
        reject_symlink_or_reparse(tls_dir, true)?;
        // P2-01 / R2-P1-01: Harden the parent TLS directory (0700 on Unix, owner-only ACL on Windows)
        // before creating or loading key files so temp files never inherit permissive ACLs.
        harden_tls_directory_permissions(tls_dir)?;

        let cert_path = tls_dir.join("server.cert.der");
        let key_path = tls_dir.join("server.key.hex");
        reject_symlink_or_reparse(&cert_path, false)?;
        reject_symlink_or_reparse(&key_path, false)?;

        let (cert_der, key_der): (Vec<u8>, Vec<u8>) = if cert_path.is_file() && key_path.is_file() {
            // P1-04: Always re-verify and enforce restrictive owner-only permissions on any
            // pre-existing/restored private key BEFORE loading secret bytes (fail closed).
            aetherdroid_security::harden_secret_file_permissions(&key_path)
                .map_err(|e| anyhow::anyhow!("harden existing TLS key ACL: {e}"))?;
            let cert = fs::read(&cert_path)?;
            let hex_str = fs::read_to_string(&key_path)?;
            let key = hex::decode(hex_str.trim()).context("decode persisted TLS private key")?;
            (cert, key)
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
            write_owner_only_key(&key_path, &hex::encode(&key_bytes))?;
            (cert_bytes, key_bytes)
        };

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

/// Serve an Axum router over TLS (`tokio-rustls` + `hyper::server::conn::http1`) with bounded
/// handshake & connection concurrency and strict header-read deadlines to prevent slowloris or
/// post-handshake idle connection exhaustion while keeping long-running streams alive (P1-10).
pub async fn serve_https(listener: TcpListener, acceptor: TlsAcceptor, app: Router) {
    const MAX_CONCURRENT_HANDSHAKES: usize = 32;
    const MAX_CONCURRENT_CONNS: usize = 128;
    const TLS_HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
    const HTTP_HEADER_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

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
            let hs_res = tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await;
            drop(hs_permit);
            let Ok(Ok(tls_stream)) = hs_res else {
                return;
            };
            let io = TokioIo::new(tls_stream);
            let hyper_svc = hyper::service::service_fn(move |req: hyper::Request<Incoming>| {
                let mut svc = router.clone();
                async move {
                    let req = req.map(axum::body::Body::new);
                    svc.call(req).await
                }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .timer(hyper_util::rt::TokioTimer::new())
                .header_read_timeout(HTTP_HEADER_READ_TIMEOUT)
                .keep_alive(false)
                .serve_connection(io, hyper_svc)
                .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn tls_identity_persists_fingerprint_and_completes_tls_handshake() {
        let dir = tempfile::tempdir().unwrap();
        let id1 = TlsIdentity::load_or_create(dir.path()).unwrap();
        assert_eq!(id1.fingerprint_sha256.len(), 64);
        let id2 = TlsIdentity::load_or_create(dir.path()).unwrap();
        assert_eq!(id1.fingerprint_sha256, id2.fingerprint_sha256);

        let app = Router::new().route("/ping", get(|| async { "pong" }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(serve_https(listener, id1.acceptor, app));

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
        let mut tls = connector.connect(server_name, tcp).await.unwrap();
        tls.write_all(b"GET /ping HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut resp = String::new();
        tls.read_to_string(&mut resp).await.unwrap();
        assert!(resp.contains("200 OK"), "unexpected HTTPS response: {resp}");
        assert!(resp.ends_with("pong"), "unexpected HTTPS body: {resp}");
        server.abort();
    }

    #[test]
    fn existing_permissive_tls_key_is_hardened_on_reload() {
        let dir = tempfile::tempdir().unwrap();
        let id1 = TlsIdentity::load_or_create(dir.path()).unwrap();
        let key_path = dir.path().join("server.key.hex");

        // Deliberately relax permissions on the existing key (simulating restored/copied key)
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&key_path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("icacls")
                .arg(&key_path)
                .arg("/grant")
                .arg("*S-1-5-32-545:(R)")
                .output();
        }

        // Reload MUST re-harden permissions before returning the identity
        let id2 = TlsIdentity::load_or_create(dir.path()).unwrap();
        assert_eq!(id1.fingerprint_sha256, id2.fingerprint_sha256);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        #[cfg(windows)]
        {
            let out = std::process::Command::new("icacls")
                .arg(&key_path)
                .output()
                .unwrap();
            let txt = String::from_utf8_lossy(&out.stdout);
            assert!(
                !txt.contains("BUILTIN\\Users") && !txt.contains("Everyone"),
                "expected existing TLS key ACL to be re-hardened, got: {txt}"
            );
        }
    }
}
