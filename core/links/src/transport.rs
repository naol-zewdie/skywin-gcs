//! Transports. UDP runs on tokio; TCP and serial are byte streams read on a blocking thread
//! with the streaming MAVLink decoder. Every transport retries forever: a link that fails is
//! reported (stats.error) and reopened, never given up.

use crate::{Inner, LinkKind, Outgoing};
use skywin_proto::codec::StreamDecoder;
use std::io::Write;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

const RETRY: Duration = Duration::from_secs(2);

pub(crate) fn spawn(inner: Arc<Inner>, idx: usize, out: mpsc::UnboundedReceiver<Outgoing>) {
    match inner.links[idx].cfg.kind.clone() {
        LinkKind::UdpListen { bind } => {
            tokio::spawn(udp(inner, idx, out, bind, None));
        }
        LinkKind::UdpConnect { remote, bind } => {
            let bind = bind.unwrap_or_else(|| "0.0.0.0:0".into());
            tokio::spawn(udp(inner, idx, out, bind, Some(remote)));
        }
        LinkKind::TcpClient { addr } => stream_thread(inner, idx, out, move || {
            let s = std::net::TcpStream::connect(&addr)?;
            s.set_nodelay(true)?;
            let w = s.try_clone()?;
            Ok((Box::new(s) as Box<dyn std::io::Read + Send>, Box::new(w) as Box<dyn Write + Send>))
        }),
        LinkKind::Serial { port, baud } => stream_thread(inner, idx, out, move || {
            let p = serialport::new(&port, baud)
                .timeout(Duration::from_secs(3600))
                .open()
                .map_err(std::io::Error::other)?;
            let w = p.try_clone().map_err(std::io::Error::other)?;
            Ok((Box::new(p) as Box<dyn std::io::Read + Send>, Box::new(w) as Box<dyn Write + Send>))
        }),
    }
}

fn set_error(inner: &Inner, idx: usize, e: impl std::fmt::Display) {
    let msg = e.to_string();
    tracing::warn!(link = %inner.links[idx].cfg.name, error = %msg, "link error");
    inner.links[idx].stats.lock().unwrap().error = Some(msg);
}

async fn udp(
    inner: Arc<Inner>,
    idx: usize,
    mut out: mpsc::UnboundedReceiver<Outgoing>,
    bind: String,
    remote: Option<String>,
) {
    loop {
        let sock = match UdpSocket::bind(&bind).await {
            Ok(s) => s,
            Err(e) => {
                set_error(&inner, idx, format!("bind {bind}: {e}"));
                tokio::time::sleep(RETRY).await;
                continue;
            }
        };
        let remote_addr: Option<SocketAddr> = match &remote {
            Some(r) => match tokio::net::lookup_host(r).await.ok().and_then(|mut a| a.next()) {
                Some(a) => Some(a),
                None => {
                    set_error(&inner, idx, format!("cannot resolve {r}"));
                    tokio::time::sleep(RETRY).await;
                    continue;
                }
            },
            None => None,
        };
        let mut buf = vec![0u8; 65536];
        loop {
            tokio::select! {
                r = sock.recv_from(&mut buf) => match r {
                    Ok((n, from)) => {
                        for f in skywin_proto::codec::decode_datagram(&buf[..n]) {
                            inner.on_frame(idx, f, Some(from));
                        }
                    }
                    // Windows reports ICMP "port unreachable" as a recv error: not fatal.
                    Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => continue,
                    Err(e) => { set_error(&inner, idx, e); break; }
                },
                msg = out.recv() => match msg {
                    Some(Outgoing::To(to, bytes)) => {
                        let targets: Vec<SocketAddr> = match (to, remote_addr) {
                            (Some(a), _) => vec![a],
                            (None, Some(r)) => vec![r],
                            (None, None) => inner.links[idx].peer_addrs(),
                        };
                        for t in targets {
                            let _ = sock.send_to(&bytes, t).await;
                        }
                    }
                    None => return,
                },
            }
        }
        tokio::time::sleep(RETRY).await;
    }
}

type Opened = std::io::Result<(Box<dyn std::io::Read + Send>, Box<dyn Write + Send>)>;

fn stream_thread(
    inner: Arc<Inner>,
    idx: usize,
    mut out: mpsc::UnboundedReceiver<Outgoing>,
    open: impl Fn() -> Opened + Send + 'static,
) {
    // The writer slot is shared between the reconnecting reader thread and the writer thread.
    let writer: Arc<std::sync::Mutex<Option<Box<dyn Write + Send>>>> = Arc::default();
    let w2 = writer.clone();
    std::thread::spawn(move || {
        while let Some(Outgoing::To(_, bytes)) = out.blocking_recv() {
            let mut slot = w2.lock().unwrap();
            if let Some(w) = slot.as_mut()
                && w.write_all(&bytes).is_err() {
                    *slot = None;
                }
        }
    });
    std::thread::spawn(move || {
        loop {
            match open() {
                Ok((r, w)) => {
                    *writer.lock().unwrap() = Some(w);
                    let mut dec = StreamDecoder::new(r);
                    loop {
                        match dec.next_frame() {
                            Ok(f) => inner.on_frame(idx, f, None),
                            Err(e) => {
                                set_error(&inner, idx, e);
                                break;
                            }
                        }
                    }
                    *writer.lock().unwrap() = None;
                }
                Err(e) => set_error(&inner, idx, e),
            }
            std::thread::sleep(RETRY);
        }
    });
}
