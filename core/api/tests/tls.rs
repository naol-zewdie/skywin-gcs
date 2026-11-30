//! SE-04 end-to-end: with `tls` configured, stations sign in over WSS; plaintext connections
//! and stations that do not trust the station certificate are refused, and the core keeps
//! serving after refusing them.

mod common;
use common::*;
use futures_util::{SinkExt, StreamExt};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use serde_json::{json, Value};
use skywin_core::config::TlsConfig;
use skywin_proto::api::LinkRole;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::Message;

fn connector(trusted_pem: &str) -> TlsConnector {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from_pem_slice(trusted_pem.as_bytes()).unwrap()).unwrap();
    let mut cfg = rustls::ClientConfig::builder_with_provider(skywin_core::tls::provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    // As browsers do; the core must pick HTTP/1.1 so the WebSocket upgrade works.
    cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    TlsConnector::from(Arc::new(cfg))
}

async fn next_json<S>(ws: &mut tokio_tungstenite::WebSocketStream<S>) -> Value
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        let m = tokio::time::timeout(Duration::from_secs(10), ws.next()).await.expect("no message").unwrap().unwrap();
        if let Message::Text(t) = m {
            return serde_json::from_str(&t).unwrap();
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stations_sign_in_over_tls_and_plaintext_is_refused() {
    let mut cfg = config("tls", vec![("radio", LinkRole::Primary, free_udp_port())]);
    let (cert, key) = skywin_core::tls::self_signed(vec!["localhost".into(), "127.0.0.1".into()]).unwrap();
    std::fs::write(cfg.data_dir.join("cert.pem"), &cert).unwrap();
    std::fs::write(cfg.data_dir.join("key.pem"), &key).unwrap();
    cfg.tls = Some(TlsConfig { cert: cfg.data_dir.join("cert.pem"), key: cfg.data_dir.join("key.pem") });
    let core = skywin_core::start(cfg, users()).await.unwrap();
    let addr = core.addr;

    // Plaintext WebSocket: refused (the handshake never completes).
    let plain = tokio::time::timeout(Duration::from_secs(5), tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))).await;
    assert!(!matches!(plain, Ok(Ok(_))), "plaintext connection must not be served");

    // A station that does not trust this certificate: handshake refused.
    let (other, _) = skywin_core::tls::self_signed(vec!["localhost".into()]).unwrap();
    let tcp = TcpStream::connect(addr).await.unwrap();
    assert!(connector(&other).connect(ServerName::try_from("localhost").unwrap(), tcp).await.is_err());

    // A station that trusts it signs in and gets snapshots, after the refused attempts.
    let tcp = TcpStream::connect(addr).await.unwrap();
    let tls = connector(&cert).connect(ServerName::try_from("localhost").unwrap(), tcp).await.unwrap();
    assert_eq!(tls.get_ref().1.alpn_protocol(), Some(&b"http/1.1"[..]));
    let (mut ws, _) = tokio_tungstenite::client_async(format!("wss://localhost:{}/ws", addr.port()), tls).await.unwrap();
    assert_eq!(next_json(&mut ws).await["type"], "hello");
    let login = json!({"type": "login", "req_id": 1, "username": "pilot", "password": PW, "station": "pilot-1"});
    ws.send(Message::Text(login.to_string().into())).await.unwrap();
    loop {
        let v = next_json(&mut ws).await;
        if v["type"] == "reply" {
            assert_eq!(v["reply"]["status"], "logged_in", "{v}");
            break;
        }
    }
    loop {
        if next_json(&mut ws).await["type"] == "snapshot" {
            break;
        }
    }
}

#[tokio::test]
async fn a_bad_certificate_stops_the_core_at_start() {
    let mut cfg = config("tls-bad", vec![("radio", LinkRole::Primary, free_udp_port())]);
    std::fs::write(cfg.data_dir.join("cert.pem"), "not a certificate").unwrap();
    std::fs::write(cfg.data_dir.join("key.pem"), "not a key").unwrap();
    cfg.tls = Some(TlsConfig { cert: cfg.data_dir.join("cert.pem"), key: cfg.data_dir.join("key.pem") });
    let e = skywin_core::start(cfg, users()).await.err().expect("must refuse to start").to_string();
    assert!(e.contains("certificate"), "{e}");

    // Listening on the network without TLS is refused too.
    let mut cfg = config("tls-open", vec![("radio", LinkRole::Primary, free_udp_port())]);
    cfg.listen = "0.0.0.0:0".into();
    let e = skywin_core::start(cfg, users()).await.err().expect("must refuse to start").to_string();
    assert!(e.contains("needs tls"), "{e}");
}
