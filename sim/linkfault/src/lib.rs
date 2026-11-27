//! Link-fault injection: a UDP proxy between an aircraft and the core.
//!
//! The aircraft sends to `listen`; the proxy forwards to `forward` (the core's UDP listen port)
//! and relays replies back. Loss, latency and a full drop can be changed while running.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::UdpSocket;

#[derive(Default)]
struct Faults {
    /// Loss in units of 0.01 % (0..=10000).
    loss: AtomicU32,
    latency_ms: AtomicU64,
    down: AtomicBool,
    passed: AtomicU64,
    dropped: AtomicU64,
}

/// Handle to change faults while the proxy runs. Dropping it does not stop the proxy.
#[derive(Clone)]
pub struct Proxy {
    faults: Arc<Faults>,
    pub listen: SocketAddr,
}

impl Proxy {
    pub fn set_loss_pct(&self, pct: f32) {
        self.faults.loss.store((pct.clamp(0.0, 100.0) * 100.0) as u32, Ordering::Relaxed);
    }
    pub fn set_latency_ms(&self, ms: u64) {
        self.faults.latency_ms.store(ms, Ordering::Relaxed);
    }
    pub fn set_down(&self, down: bool) {
        self.faults.down.store(down, Ordering::Relaxed);
    }
    pub fn counts(&self) -> (u64, u64) {
        (self.faults.passed.load(Ordering::Relaxed), self.faults.dropped.load(Ordering::Relaxed))
    }

    /// Bind `listen` and start relaying to `forward`.
    pub async fn spawn(listen: &str, forward: &str) -> std::io::Result<Self> {
        let outer = Arc::new(UdpSocket::bind(listen).await?);
        let inner = Arc::new(UdpSocket::bind("127.0.0.1:0").await?);
        let forward: SocketAddr = tokio::net::lookup_host(forward)
            .await?
            .next()
            .ok_or_else(|| std::io::Error::other("cannot resolve forward address"))?;
        let faults = Arc::new(Faults::default());
        let client: Arc<Mutex<Option<SocketAddr>>> = Arc::default();
        let listen = outer.local_addr()?;

        // aircraft -> core
        {
            let (outer, inner, faults, client) = (outer.clone(), inner.clone(), faults.clone(), client.clone());
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let mut rng = Rng::new(0x5EED_1234);
                loop {
                    let Ok((n, from)) = recv(&outer, &mut buf).await else { continue };
                    *client.lock().unwrap() = Some(from);
                    relay(&inner, forward, buf[..n].to_vec(), &faults, &mut rng);
                }
            });
        }
        // core -> aircraft
        {
            let faults = faults.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let mut rng = Rng::new(0xC0FF_EE77);
                loop {
                    let Ok((n, _)) = recv(&inner, &mut buf).await else { continue };
                    let to = *client.lock().unwrap();
                    if let Some(to) = to {
                        relay(&outer, to, buf[..n].to_vec(), &faults, &mut rng);
                    }
                }
            });
        }
        Ok(Self { faults, listen })
    }
}

async fn recv(sock: &UdpSocket, buf: &mut [u8]) -> std::io::Result<(usize, SocketAddr)> {
    loop {
        match sock.recv_from(buf).await {
            Ok(x) => return Ok(x),
            // Windows: ICMP port unreachable from an earlier send.
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => continue,
            Err(e) => return Err(e),
        }
    }
}

fn relay(sock: &Arc<UdpSocket>, to: SocketAddr, data: Vec<u8>, f: &Faults, rng: &mut Rng) {
    let loss = f.loss.load(Ordering::Relaxed);
    if f.down.load(Ordering::Relaxed) || (loss > 0 && rng.below(10_000) < loss) {
        f.dropped.fetch_add(1, Ordering::Relaxed);
        return;
    }
    f.passed.fetch_add(1, Ordering::Relaxed);
    let latency = f.latency_ms.load(Ordering::Relaxed);
    let sock = sock.clone();
    if latency == 0 {
        let _ = sock.try_send_to(&data, to);
    } else {
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(latency)).await;
            let _ = sock.send_to(&data, to).await;
        });
    }
}

/// xorshift64*: deterministic loss patterns for repeatable tests.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }
    fn below(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        ((self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) % n as u64) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn loss_and_down() {
        let sink = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let p = Proxy::spawn("127.0.0.1:0", &sink.local_addr().unwrap().to_string()).await.unwrap();
        let src = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        p.set_loss_pct(50.0);
        for _ in 0..400 {
            src.send_to(b"x", p.listen).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        let (passed, dropped) = p.counts();
        assert_eq!(passed + dropped, 400);
        assert!((150..250).contains(&passed), "{passed}");
        p.set_loss_pct(0.0);
        p.set_down(true);
        src.send_to(b"x", p.listen).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(p.counts().1, dropped + 1);
    }
}
