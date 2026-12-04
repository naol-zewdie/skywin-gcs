//! Link manager: opens every configured link, measures it, picks the link used to reach each
//! aircraft (primary first, backup when the primary goes quiet) and routes frames to and from
//! external tools. A failing link never drops the aircraft while another link still hears it.

pub mod router;
pub mod stats;
mod transport;

use serde::{Deserialize, Serialize};
use skywin_proto::api::{LinkRole, LinkState, LinkStatus};
use skywin_proto::codec::{Encoder, Frame};
use skywin_proto::mavlink::dialects::common::*;
use skywin_proto::MavMessage;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

pub use stats::Stats;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LinkKind {
    /// Listen for an autopilot that sends to us (PX4 SITL sends to 14550, radios via mavlink-router).
    UdpListen { bind: String },
    /// Send to a fixed address (e.g. an aircraft on the ZeroTier network).
    UdpConnect { remote: String, #[serde(default)] bind: Option<String> },
    /// TCP client, reconnects automatically.
    TcpClient { addr: String },
    /// Serial radio (SiK, Microhard, ...).
    Serial { port: String, baud: u32 },
}

impl LinkKind {
    pub fn label(&self) -> String {
        match self {
            Self::UdpListen { bind } => format!("udp listen {bind}"),
            Self::UdpConnect { remote, .. } => format!("udp {remote}"),
            Self::TcpClient { addr } => format!("tcp {addr}"),
            Self::Serial { port, baud } => format!("serial {port} @{baud}"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LinkConfig {
    pub name: String,
    pub role: LinkRole,
    #[serde(flatten)]
    pub kind: LinkKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkTimings {
    /// A link with nothing received for this long is down.
    #[serde(default = "default_down_ms")]
    pub down_after_ms: u64,
    /// An aircraft not heard on a link for this long is not reachable over it (failover).
    #[serde(default = "default_quiet_ms")]
    pub aircraft_quiet_ms: u64,
    /// Loss above this marks the link degraded.
    #[serde(default = "default_degraded_loss")]
    pub degraded_loss_pct: f32,
    /// Round-trip time above this marks the link degraded.
    #[serde(default = "default_degraded_rtt")]
    pub degraded_rtt_ms: f32,
}

fn default_down_ms() -> u64 { 3000 }
fn default_quiet_ms() -> u64 { 2000 }
fn default_degraded_loss() -> f32 { 10.0 }
fn default_degraded_rtt() -> f32 { 1000.0 }

impl Default for LinkTimings {
    fn default() -> Self {
        Self {
            down_after_ms: default_down_ms(),
            aircraft_quiet_ms: default_quiet_ms(),
            degraded_loss_pct: default_degraded_loss(),
            degraded_rtt_ms: default_degraded_rtt(),
        }
    }
}

/// A frame received from an aircraft link (after de-duplication across links).
#[derive(Debug, Clone)]
pub struct Inbound {
    pub link: String,
    pub frame: Frame,
    pub at: Instant,
    /// Set when this frame showed that the aircraft holds its pending signing key, which is
    /// now the active key (SE-03).
    pub promoted: Option<skywin_signing::Promoted>,
}

#[derive(Debug)]
pub(crate) enum Outgoing {
    /// Send to this peer, or to every known peer of the link when `None`.
    To(Option<SocketAddr>, Vec<u8>),
}

#[derive(Debug, Clone, Copy)]
struct Peer {
    addr: Option<SocketAddr>,
    last_rx: Instant,
}

pub(crate) struct Link {
    pub cfg: LinkConfig,
    pub stats: Mutex<Stats>,
    pub tx_packets: AtomicU64,
    out: mpsc::UnboundedSender<Outgoing>,
    peers: Mutex<HashMap<u8, Peer>>,
}

impl Link {
    fn send(&self, to: Option<SocketAddr>, bytes: Vec<u8>) {
        self.tx_packets.fetch_add(1, Ordering::Relaxed);
        let _ = self.out.send(Outgoing::To(to, bytes));
    }

    fn peer_addrs(&self) -> Vec<SocketAddr> {
        self.peers.lock().unwrap().values().filter_map(|p| p.addr).collect()
    }
}

pub(crate) struct Inner {
    links: Vec<Arc<Link>>,
    inbound: mpsc::UnboundedSender<Inbound>,
    timings: LinkTimings,
    maintenance: bool,
    /// Recently seen (sysid, compid, msgid, payload hash) to drop the copy from a second link.
    recent: Mutex<HashMap<(u8, u8, u32, u64), Instant>>,
    encoder: Mutex<Encoder>,
    /// MAVLink signing keys (SE-03). Every frame to an aircraft with an active key is signed.
    signer: Option<Arc<skywin_signing::Signer>>,
    /// TIMESYNC requests we sent: ts1 -> (link index, sent at).
    timesync: Mutex<HashMap<i64, (usize, Instant)>>,
    epoch: Instant,
}

/// Handle to the running link manager. Cheap to clone.
#[derive(Clone)]
pub struct LinkManager {
    inner: Arc<Inner>,
}

impl LinkManager {
    /// Open every link. Received aircraft frames arrive on the returned channel.
    pub fn start(
        configs: Vec<LinkConfig>,
        timings: LinkTimings,
        maintenance: bool,
        signer: Option<Arc<skywin_signing::Signer>>,
    ) -> (Self, mpsc::UnboundedReceiver<Inbound>) {
        let (inbound, rx) = mpsc::unbounded_channel();
        let mut links = Vec::new();
        let mut transports = Vec::new();
        for cfg in configs {
            let (out, out_rx) = mpsc::unbounded_channel();
            let link = Arc::new(Link {
                cfg,
                stats: Mutex::new(Stats::default()),
                tx_packets: AtomicU64::new(0),
                out,
                peers: Mutex::new(HashMap::new()),
            });
            transports.push((links.len(), out_rx));
            links.push(link);
        }
        let inner = Arc::new(Inner {
            links,
            inbound,
            timings,
            maintenance,
            recent: Mutex::new(HashMap::new()),
            encoder: Mutex::new(Encoder::gcs()),
            signer,
            timesync: Mutex::new(HashMap::new()),
            epoch: Instant::now(),
        });
        for (idx, out_rx) in transports {
            transport::spawn(inner.clone(), idx, out_rx);
        }
        tokio::spawn(housekeeping(inner.clone()));
        (Self { inner }, rx)
    }

    /// Encode with the GCS identity and send to one aircraft over its best link.
    /// Returns the link used, or `None` when no link currently hears the aircraft.
    pub fn send_to(&self, system_id: u8, msg: &MavMessage) -> Option<String> {
        let bytes = self.inner.encoder.lock().unwrap().encode(msg);
        let (idx, addr) = self.inner.best_link(system_id, Instant::now())?;
        let link = &self.inner.links[idx];
        link.send(addr, self.inner.signed(system_id, idx, bytes));
        Some(link.cfg.name.clone())
    }

    /// Send a frame signed with a given key instead of the aircraft's active key: only for the
    /// SETUP_SIGNING that loads a first key onto an aircraft that holds none.
    pub fn send_signed_with(&self, system_id: u8, msg: &MavMessage, key: &skywin_signing::frame::Key) -> Option<String> {
        let bytes = self.inner.encoder.lock().unwrap().encode(msg);
        let (idx, addr) = self.inner.best_link(system_id, Instant::now())?;
        let signed = skywin_signing::frame::sign(&bytes, key, link_id(idx), skywin_signing::frame::timestamp_now())?;
        let link = &self.inner.links[idx];
        link.send(addr, signed);
        Some(link.cfg.name.clone())
    }

    /// The signing keys, when the station signs.
    pub fn signer(&self) -> Option<&Arc<skywin_signing::Signer>> {
        self.inner.signer.as_ref()
    }

    /// The link currently used to reach an aircraft.
    pub fn active_link(&self, system_id: u8) -> Option<String> {
        self.inner
            .best_link(system_id, Instant::now())
            .map(|(i, _)| self.inner.links[i].cfg.name.clone())
    }

    /// Round-trip time to use for ACK timeouts on the aircraft's active link.
    pub fn rtt_ms(&self, system_id: u8) -> Option<f32> {
        let (idx, _) = self.inner.best_link(system_id, Instant::now())?;
        self.inner.links[idx].stats.lock().unwrap().rtt_ms
    }

    pub fn status(&self) -> Vec<LinkStatus> {
        let now = Instant::now();
        self.inner.links.iter().map(|l| self.inner.status_of(l, now)).collect()
    }

    pub fn role_of(&self, link: &str) -> Option<LinkRole> {
        self.inner.links.iter().find(|l| l.cfg.name == link).map(|l| l.cfg.role)
    }
}

/// The MAVLink signature link id of a link: its position in the config.
fn link_id(idx: usize) -> u8 {
    idx.min(255) as u8
}

impl Inner {
    /// `bytes` as they must go to `system_id` over link `idx`: signed when the aircraft has an
    /// active key.
    fn signed(&self, system_id: u8, idx: usize, bytes: Vec<u8>) -> Vec<u8> {
        self.signer.as_ref().and_then(|s| s.sign_for(system_id, link_id(idx), &bytes)).unwrap_or(bytes)
    }

    fn has_active_key(&self, system_id: u8) -> bool {
        self.signer.as_ref().is_some_and(|s| s.with_store(|k| k.active(system_id).is_some()))
    }

    fn status_of(&self, l: &Link, now: Instant) -> LinkStatus {
        let s = l.stats.lock().unwrap();
        let age = s.last_rx_age(now);
        let loss = s.loss_pct(now);
        let state = match age {
            None => LinkState::Waiting,
            Some(a) if a > Duration::from_millis(self.timings.down_after_ms) => LinkState::Down,
            Some(_)
                if loss.is_some_and(|p| p > self.timings.degraded_loss_pct)
                    || s.rtt_ms.is_some_and(|r| r > self.timings.degraded_rtt_ms) =>
            {
                LinkState::Degraded
            }
            Some(_) => LinkState::Up,
        };
        LinkStatus {
            name: l.cfg.name.clone(),
            role: l.cfg.role,
            kind: l.cfg.kind.label(),
            state,
            loss_pct: loss,
            latency_ms: s.rtt_ms,
            rssi: s.rssi,
            rx_packets: s.rx_packets,
            tx_packets: l.tx_packets.load(Ordering::Relaxed),
            last_rx_age_ms: age.map(|a| a.as_millis() as u64),
            error: s.error.clone(),
        }
    }

    /// Primary links first, then backups: the first one that heard the aircraft recently.
    fn best_link(&self, system_id: u8, now: Instant) -> Option<(usize, Option<SocketAddr>)> {
        let quiet = Duration::from_millis(self.timings.aircraft_quiet_ms);
        let mut best: Option<(u8, Instant, usize, Option<SocketAddr>)> = None;
        for (i, l) in self.links.iter().enumerate() {
            let rank = match l.cfg.role {
                LinkRole::Primary => 0,
                LinkRole::Backup => 1,
                LinkRole::External => continue,
            };
            let Some(peer) = l.peers.lock().unwrap().get(&system_id).copied() else { continue };
            if now.saturating_duration_since(peer.last_rx) > quiet {
                continue;
            }
            let better = match best {
                None => true,
                Some((r, t, _, _)) => rank < r || (rank == r && peer.last_rx > t),
            };
            if better {
                best = Some((rank, peer.last_rx, i, peer.addr));
            }
        }
        best.map(|(_, _, i, a)| (i, a))
    }

    /// Called by transports for every received frame.
    pub(crate) fn on_frame(&self, idx: usize, frame: Frame, from: Option<SocketAddr>) {
        let now = Instant::now();
        let link = &self.links[idx];
        link.stats.lock().unwrap().on_frame(
            now,
            frame.system_id,
            frame.component_id,
            frame.sequence,
            frame.raw.len(),
        );

        if link.cfg.role == LinkRole::External {
            self.handle_external(link, frame, from, now);
            return;
        }
        // Remember the peer so we can answer (and fail over) per aircraft.
        if frame.system_id != skywin_proto::codec::GCS_SYSTEM_ID {
            link.peers.lock().unwrap().insert(frame.system_id, Peer { addr: from, last_rx: now });
        }

        match &frame.msg {
            Some(MavMessage::TIMESYNC(t)) => {
                self.on_timesync(idx, frame.system_id, t, from);
                return;
            }
            Some(MavMessage::RADIO_STATUS(r)) => link.stats.lock().unwrap().rssi = Some(r.rssi),
            _ => {}
        }

        // Forward raw to external tools before de-duplication (they do their own).
        for ext in self.links.iter().filter(|l| l.cfg.role == LinkRole::External) {
            ext.send(None, frame.raw.clone());
        }

        // The same message arriving over a second link: autopilots number each link's packets
        // separately, so compare content, not sequence numbers. Telemetry payloads change every
        // sample (timestamps), so an identical payload within the window is a duplicate.
        let key = (frame.system_id, frame.component_id, frame.message_id, payload_hash(frame.payload()));
        {
            let mut recent = self.recent.lock().unwrap();
            if let Some(t) = recent.get(&key)
                && now.saturating_duration_since(*t) < DEDUPE_WINDOW {
                    return;
                }
            recent.insert(key, now);
        }
        let promoted = self.signer.as_ref().and_then(|s| s.observe(frame.system_id, frame.component_id, &frame.raw, now));
        let _ = self.inbound.send(Inbound { link: link.cfg.name.clone(), frame, at: now, promoted });
    }

    fn handle_external(&self, link: &Link, frame: Frame, from: Option<SocketAddr>, now: Instant) {
        link.peers.lock().unwrap().insert(0, Peer { addr: from, last_rx: now });
        if !router::external_may_send(frame.msg.as_ref(), self.maintenance) {
            link.stats.lock().unwrap().blocked += 1;
            tracing::warn!(
                link = %link.cfg.name,
                msg_id = frame.message_id,
                "blocked a message from an external tool (not in maintenance mode)"
            );
            return;
        }
        let target = frame
            .msg
            .as_ref()
            .and_then(skywin_proto::mavlink::Message::target_system_id)
            .filter(|t| *t != 0);
        let systems: Vec<u8> = match target {
            Some(t) => vec![t],
            None => self.known_systems(),
        };
        for sys in systems {
            if let Some((i, addr)) = self.best_link(sys, now) {
                // Re-signed for the aircraft: QGroundControl does not hold its key.
                self.links[i].send(addr, self.signed(sys, i, frame.raw.clone()));
            }
        }
    }

    fn known_systems(&self) -> Vec<u8> {
        let mut v: Vec<u8> = self
            .links
            .iter()
            .filter(|l| l.cfg.role != LinkRole::External)
            .flat_map(|l| l.peers.lock().unwrap().keys().copied().collect::<Vec<_>>())
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    fn now_ns(&self) -> i64 {
        self.epoch.elapsed().as_nanos() as i64 + 1
    }

    fn on_timesync(&self, idx: usize, system_id: u8, t: &TIMESYNC_DATA, from: Option<SocketAddr>) {
        if t.tc1 == 0 {
            // The aircraft asks for our time: answer on the same link.
            let reply = MavMessage::TIMESYNC(TIMESYNC_DATA { tc1: self.now_ns(), ts1: t.ts1 });
            let bytes = self.encoder.lock().unwrap().encode(&reply);
            self.links[idx].send(from, self.signed(system_id, idx, bytes));
        } else if let Some((sent_idx, at)) = self.timesync.lock().unwrap().remove(&t.ts1) {
            self.links[sent_idx].stats.lock().unwrap().on_rtt(at.elapsed());
        }
    }

    fn tick(&self) {
        let now = Instant::now();
        let heartbeat = MavMessage::HEARTBEAT(HEARTBEAT_DATA {
            custom_mode: 0,
            mavtype: MavType::MAV_TYPE_GCS,
            autopilot: MavAutopilot::MAV_AUTOPILOT_INVALID,
            base_mode: MavModeFlag::empty(),
            system_status: MavState::MAV_STATE_ACTIVE,
            mavlink_version: 3,
        });
        self.timesync.lock().unwrap().retain(|_, (_, at)| at.elapsed() < Duration::from_secs(10));
        self.recent.lock().unwrap().retain(|_, t| now.saturating_duration_since(*t) < Duration::from_secs(1));
        for (i, l) in self.links.iter().enumerate() {
            if l.cfg.role == LinkRole::External {
                continue;
            }
            // Our heartbeat tells PX4 a GCS is present (it drives PX4's own GCS-loss failsafe).
            let hb = self.encoder.lock().unwrap().encode(&heartbeat);
            let ts1 = self.now_ns();
            let ts = self
                .encoder
                .lock()
                .unwrap()
                .encode(&MavMessage::TIMESYNC(TIMESYNC_DATA { tc1: 0, ts1 }));
            // An aircraft enforcing signing ignores an unsigned heartbeat and would declare the
            // ground station lost, so each aircraft with a key gets its own signed copy. An
            // address with an aircraft without a key (or nothing heard yet) gets the plain one.
            let peers: Vec<(u8, Option<SocketAddr>)> = l.peers.lock().unwrap().iter().map(|(s, p)| (*s, p.addr)).collect();
            let mut plain: Vec<Option<SocketAddr>> = Vec::new();
            for (sys, addr) in &peers {
                if self.has_active_key(*sys) {
                    l.send(*addr, self.signed(*sys, i, hb.clone()));
                    l.send(*addr, self.signed(*sys, i, ts.clone()));
                } else if !plain.contains(addr) {
                    plain.push(*addr);
                }
            }
            if peers.is_empty() {
                plain.push(None);
            }
            for a in plain {
                l.send(a, hb.clone());
                l.send(a, ts.clone());
            }
            self.timesync.lock().unwrap().insert(ts1, (i, now));
        }
    }
}

const DEDUPE_WINDOW: Duration = Duration::from_millis(300);

fn payload_hash(p: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    p.hash(&mut h);
    h.finish()
}

async fn housekeeping(inner: Arc<Inner>) {
    let mut iv = tokio::time::interval(Duration::from_secs(1));
    loop {
        iv.tick().await;
        inner.tick();
    }
}
