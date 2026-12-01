//! TLS for Skywin services (SE-04): the core (stations reach it over HTTPS/WSS) and the
//! operations server (stations sync to it over HTTPS). Both refuse to listen beyond
//! localhost without a certificate.
//!
//! The certificate is usually self-signed per field station (`skywin-core tls self-signed`).
//! Station laptops trust that one certificate. Operators compare its SHA-256 fingerprint,
//! which the core logs at start-up, with the one shown by the browser.

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::server::TlsStream;
use tokio_rustls::TlsAcceptor;

/// A slow or silent client gets this long to finish the handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// The rustls crypto provider used everywhere in Skywin (ring; builds with the GNU toolchain).
pub fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Make ring the process-wide rustls provider. HTTP clients built without their own TLS
/// configuration (reqwest without a bundled provider) need it; calling it twice is harmless.
pub fn install_default_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

fn read_certs(cert: &Path) -> anyhow::Result<Vec<CertificateDer<'static>>> {
    let certs = CertificateDer::pem_file_iter(cert)
        .map_err(|e| anyhow::anyhow!("cannot read certificate {}: {e}", cert.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| anyhow::anyhow!("bad certificate {}: {e}", cert.display()))?;
    if certs.is_empty() {
        anyhow::bail!("no certificate in {}", cert.display());
    }
    Ok(certs)
}

/// Server configuration from PEM files: the certificate (chain) and its private key.
pub fn server_config(cert: &Path, key: &Path) -> anyhow::Result<Arc<ServerConfig>> {
    let certs = read_certs(cert)?;
    let key = PrivateKeyDer::from_pem_file(key).map_err(|e| anyhow::anyhow!("cannot read private key {}: {e}", key.display()))?;
    let mut cfg = ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| anyhow::anyhow!("certificate and key do not match: {e}"))?;
    // WebSocket upgrades need HTTP/1.1.
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(cfg))
}

/// Client configuration that trusts exactly the certificates in `ca` (a self-signed station
/// or server certificate, or an internal CA), instead of the public web PKI.
pub fn client_config(ca: &Path) -> anyhow::Result<ClientConfig> {
    let mut roots = RootCertStore::empty();
    for c in read_certs(ca)? {
        roots.add(c).map_err(|e| anyhow::anyhow!("unusable certificate in {}: {e}", ca.display()))?;
    }
    Ok(ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

/// True when `listen` only accepts connections from this machine.
pub fn listen_is_local(listen: &str) -> bool {
    if let Ok(a) = listen.parse::<SocketAddr>() {
        return a.ip().is_loopback();
    }
    listen.rsplit_once(':').is_some_and(|(host, _)| host.eq_ignore_ascii_case("localhost"))
}

/// SHA-256 fingerprint of the first certificate, as browsers show it (AB:CD:...).
pub fn fingerprint(cert: &Path) -> anyhow::Result<String> {
    let certs = read_certs(cert)?;
    let digest = Sha256::digest(certs[0].as_ref());
    Ok(digest.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":"))
}

/// A new self-signed certificate for the given host names and IP addresses.
/// Returns (certificate PEM, private key PEM).
pub fn self_signed(names: Vec<String>) -> anyhow::Result<(String, String)> {
    if names.is_empty() {
        anyhow::bail!("give at least one host name or IP address the stations will use");
    }
    let ck = rcgen::generate_simple_self_signed(names)?;
    Ok((ck.cert.pem(), ck.key_pair.serialize_pem()))
}

/// TCP listener that hands axum only connections that completed the TLS handshake.
/// Handshakes run in their own tasks, so one slow or plaintext client never holds up others.
pub struct TlsListener {
    rx: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
    addr: SocketAddr,
}

impl TlsListener {
    pub fn new(tcp: TcpListener, cfg: Arc<ServerConfig>) -> std::io::Result<Self> {
        let addr = tcp.local_addr()?;
        let (tx, rx) = mpsc::channel(64);
        let acceptor = TlsAcceptor::from(cfg);
        tokio::spawn(async move {
            loop {
                let (sock, peer) = match tcp.accept().await {
                    Ok(x) => x,
                    Err(e) => {
                        // Usually out of file handles; back off instead of spinning.
                        tracing::warn!(error = %e, "accept failed");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                };
                if tx.is_closed() {
                    break;
                }
                let (acceptor, tx) = (acceptor.clone(), tx.clone());
                tokio::spawn(async move {
                    match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(sock)).await {
                        Ok(Ok(s)) => {
                            let _ = tx.send((s, peer)).await;
                        }
                        Ok(Err(e)) => tracing::info!(%peer, error = %e, "TLS handshake refused"),
                        Err(_) => tracing::info!(%peer, "TLS handshake timed out"),
                    }
                });
            }
        });
        Ok(Self { rx, addr })
    }
}

impl axum::serve::Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.rx.recv().await {
            Some(c) => c,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        Ok(self.addr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_signed_round_trip() {
        let dir = std::env::temp_dir().join(format!("skywin-tls-unit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (cert, key) = self_signed(vec!["field-station-1.local".into(), "192.168.1.10".into()]).unwrap();
        std::fs::write(dir.join("cert.pem"), cert).unwrap();
        std::fs::write(dir.join("key.pem"), key).unwrap();
        server_config(&dir.join("cert.pem"), &dir.join("key.pem")).unwrap();
        let fp = fingerprint(&dir.join("cert.pem")).unwrap();
        assert_eq!(fp.len(), 32 * 3 - 1);
        // A key from another certificate is refused.
        let (_, other) = self_signed(vec!["x".into()]).unwrap();
        std::fs::write(dir.join("other.pem"), other).unwrap();
        assert!(server_config(&dir.join("cert.pem"), &dir.join("other.pem")).is_err());
        assert!(self_signed(vec![]).is_err());
        client_config(&dir.join("cert.pem")).unwrap();
    }

    #[test]
    fn local_listen() {
        for l in ["127.0.0.1:8710", "[::1]:1", "localhost:8710", "LOCALHOST:1"] {
            assert!(listen_is_local(l), "{l}");
        }
        for l in ["0.0.0.0:8710", "192.168.1.10:8710", "[::]:1", "station.local:8710"] {
            assert!(!listen_is_local(l), "{l}");
        }
    }
}
