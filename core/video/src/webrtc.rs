//! Live video to browsers (plan section 9, ADR 0005): the payload's H.264 is passed through
//! over WebRTC as it arrives, with no decoding or re-encoding. The browser sends an SDP offer,
//! the answer is ICE-lite with host candidates only (no STUN or TURN: stations and remote
//! viewers reach these addresses directly, over the station network or ZeroTier/WireGuard),
//! and each viewer gets its own peer connection fed from one broadcast of video frames. The
//! core feeds it from the payload's stream; the operations server feeds it from the stations'
//! live uplinks, so a stream crosses the station's uplink once however many people watch.
//!
//! A viewer starts at the next key frame. Payloads often send the parameter sets (SPS, PPS)
//! only now and then, so the latest ones are kept and put in front of a key frame that lacks
//! them.
//!
//! Quality adapts per viewer (VI-05) without re-encoding: a viewer whose link loses packets
//! (from the browser's receiver reports) gets key frames only, a picture about once per key
//! frame interval instead of a frozen or smeared one, and full rate again once the link has
//! been clean for a while (see [`Adapt`]). When the browser asks for a key frame (its picture
//! is broken), the core cannot ask the payload for one, so that viewer skips to the payload's
//! next key frame rather than receive frames it cannot decode.

use crate::ingest::Event as Ingested;
use crate::ts::VideoCodec;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use str0m::change::SdpOffer;
use str0m::format::Codec;
use str0m::media::{MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};
use tokio::net::UdpSocket;
use tokio::sync::{broadcast, mpsc};

/// More viewers than this are refused: each costs the full video bit rate on the network.
pub const MAX_VIEWERS: usize = 8;
/// A peer that has not connected by then is dropped.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// Cheap to clone: every clone feeds the same viewers.
#[derive(Clone)]
pub struct LiveView {
    source: broadcast::Sender<Ingested>,
    /// Addresses offered to browsers as host candidates.
    ips: Vec<IpAddr>,
    /// UDP ports to send from (inclusive), when only some are open (a server in a container).
    ports: Option<(u16, u16)>,
    viewers: Arc<AtomicUsize>,
    /// Viewers on key frames only (lossy links).
    slow: Arc<AtomicUsize>,
    params: Arc<Mutex<ParamSets>>,
}

/// The latest H.264 parameter sets seen on the stream, shared by every viewer: a viewer that
/// joins after the payload last sent them still needs them to start.
#[derive(Default, Clone)]
struct ParamSets {
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
}

/// Why an offer was not answered: (code, message) for the reply.
pub type Refusal = (&'static str, String);

impl LiveView {
    /// `source`: the video frames to forward. `ips`: addresses to offer; empty means loopback
    /// plus the address of the interface that holds the default route. `ports`: the UDP port
    /// range to use, or any free port.
    pub fn new(source: broadcast::Sender<Ingested>, ips: &[IpAddr], ports: Option<(u16, u16)>) -> Self {
        str0m::crypto::from_feature_flags().install_process_default();
        let ips = if ips.is_empty() { default_ips() } else { ips.to_vec() };
        let params = Arc::new(Mutex::new(ParamSets::default()));
        let (mut rx, keep) = (source.subscribe(), params.clone());
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(Ingested::Video { codec: VideoCodec::H264, key: true, data, .. }) => {
                        let mut p = keep.lock().unwrap();
                        for n in split_nals(&data) {
                            match n[0] & 0x1f {
                                7 => p.sps = Some(n.to_vec()),
                                8 => p.pps = Some(n.to_vec()),
                                _ => {}
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
        });
        Self { source, ips, ports, viewers: Arc::new(AtomicUsize::new(0)), slow: Arc::new(AtomicUsize::new(0)), params }
    }

    /// The latest H.264 parameter sets (SPS then PPS) as Annex B, when both have been seen.
    pub fn parameter_sets(&self) -> Option<Vec<u8>> {
        let p = self.params.lock().unwrap();
        let (sps, pps) = (p.sps.as_ref()?, p.pps.as_ref()?);
        let mut out = Vec::with_capacity(sps.len() + pps.len() + 8);
        for n in [sps, pps] {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(n);
        }
        Some(out)
    }

    pub fn viewers(&self) -> usize {
        self.viewers.load(Ordering::Relaxed)
    }

    /// Viewers getting key frames only because their link loses packets.
    pub fn slow_viewers(&self) -> usize {
        self.slow.load(Ordering::Relaxed)
    }

    /// Answer a browser's offer and start sending to it. Returns the SDP answer.
    pub async fn answer(&self, offer: &str) -> Result<String, Refusal> {
        let offer = SdpOffer::from_sdp_string(offer).map_err(|e| ("bad_request", format!("not a valid SDP offer: {e}")))?;
        if self.viewers.fetch_add(1, Ordering::SeqCst) >= MAX_VIEWERS {
            self.viewers.fetch_sub(1, Ordering::SeqCst);
            return Err(("busy", format!("already {MAX_VIEWERS} video viewers on this station")));
        }
        let guard = ViewerGuard(self.viewers.clone());
        let mut rtc = RtcConfig::new()
            .clear_codecs()
            .enable_h264(true)
            .set_ice_lite(true)
            .set_stats_interval(Some(STATS_EVERY))
            .build(Instant::now());
        let mut sockets = Vec::new();
        for ip in &self.ips {
            let Some(sock) = bind(*ip, self.ports).await else { continue };
            let Ok(addr) = sock.local_addr() else { continue };
            let Ok(c) = Candidate::host(addr, "udp") else { continue };
            rtc.add_local_candidate(c);
            sockets.push(Arc::new(sock));
        }
        if sockets.is_empty() {
            return Err(("unavailable", "no network address to send video from".into()));
        }
        let answer = rtc.sdp_api().accept_offer(offer).map_err(|e| ("bad_request", format!("offer not accepted: {e}")))?;
        let rx = self.source.subscribe();
        let (params, slow) = (self.params.clone(), self.slow.clone());
        tokio::spawn(async move {
            let _guard = guard;
            if let Err(e) = run(rtc, sockets, rx, params, slow).await {
                tracing::info!(error = %e, "video viewer ended");
            }
        });
        Ok(answer.to_sdp_string())
    }
}

struct ViewerGuard(Arc<AtomicUsize>);
impl Drop for ViewerGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A UDP socket on `ip`: any free port, or the first free one in the range.
async fn bind(ip: IpAddr, ports: Option<(u16, u16)>) -> Option<UdpSocket> {
    let Some((lo, hi)) = ports else { return UdpSocket::bind(SocketAddr::new(ip, 0)).await.ok() };
    for p in lo..=hi {
        if let Ok(s) = UdpSocket::bind(SocketAddr::new(ip, p)).await {
            return Some(s);
        }
    }
    tracing::warn!(%ip, lo, hi, "no free UDP port for a video viewer");
    None
}

fn default_ips() -> Vec<IpAddr> {
    let mut ips = vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];
    // Connecting a UDP socket sends nothing; it only picks the outgoing interface.
    if let Ok(s) = std::net::UdpSocket::bind("0.0.0.0:0")
        && s.connect("192.0.2.1:9").is_ok()
        && let Ok(a) = s.local_addr()
        && !a.ip().is_loopback()
        && !a.ip().is_unspecified()
    {
        ips.push(a.ip());
    }
    ips
}

/// How often str0m reports the viewer's loss (from its receiver reports).
const STATS_EVERY: Duration = Duration::from_secs(1);
/// Loss at which a viewer drops to key frames only, and below which its link counts as clean.
pub const LOSS_REDUCE: f32 = 0.05;
pub const LOSS_CLEAN: f32 = 0.01;
/// Clean time before full rate is tried again; doubled after each relapse, up to the maximum.
pub const RETRY_FIRST: Duration = Duration::from_secs(10);
pub const RETRY_MAX: Duration = Duration::from_secs(80);
/// Full rate this long forgets earlier relapses.
const SETTLED: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Reduce,
    Restore,
}

/// Per-viewer quality from the loss its browser reports (VI-05). The payload's stream is
/// passed through, so the only lower quality available without re-encoding is fewer frames:
/// key frames only, which decode on their own.
#[derive(Debug, Clone)]
pub struct Adapt {
    key_only: bool,
    clean_since: Option<Instant>,
    wait: Duration,
    full_since: Instant,
}

impl Adapt {
    pub fn new(now: Instant) -> Self {
        Self { key_only: false, clean_since: None, wait: RETRY_FIRST, full_since: now }
    }

    pub fn key_only(&self) -> bool {
        self.key_only
    }

    /// One loss report (fraction 0..1; `None` when no receiver report came in).
    pub fn report(&mut self, loss: Option<f32>, now: Instant) -> Option<Change> {
        let loss = loss?;
        if !self.key_only {
            if loss < LOSS_REDUCE {
                return None;
            }
            if now.saturating_duration_since(self.full_since) >= SETTLED {
                self.wait = RETRY_FIRST;
            }
            self.key_only = true;
            self.clean_since = None;
            return Some(Change::Reduce);
        }
        if loss >= LOSS_CLEAN {
            self.clean_since = None;
            return None;
        }
        let since = *self.clean_since.get_or_insert(now);
        if now.saturating_duration_since(since) < self.wait {
            return None;
        }
        self.key_only = false;
        self.full_since = now;
        self.wait = (self.wait * 2).min(RETRY_MAX);
        Some(Change::Restore)
    }
}

/// What the viewer has sent so far.
struct Feed {
    mid: Option<Mid>,
    connected: bool,
    /// Sending since a key frame; false until the next one after a gap.
    started: bool,
    frames: u64,
    adapt: Adapt,
    /// The station-wide count of viewers on key frames only.
    slow: Arc<AtomicUsize>,
}

impl Drop for Feed {
    fn drop(&mut self) {
        if self.adapt.key_only() {
            self.slow.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

async fn run(
    mut rtc: Rtc,
    sockets: Vec<Arc<UdpSocket>>,
    mut rx: broadcast::Receiver<Ingested>,
    params: Arc<Mutex<ParamSets>>,
    slow: Arc<AtomicUsize>,
) -> anyhow::Result<()> {
    let (net_tx, mut net_rx) = mpsc::channel::<(SocketAddr, SocketAddr, Vec<u8>)>(256);
    let mut readers = Vec::new();
    for s in &sockets {
        let (s, tx) = (s.clone(), net_tx.clone());
        readers.push(tokio::spawn(async move {
            let local = s.local_addr().expect("bound");
            let mut buf = vec![0u8; 2000];
            loop {
                match s.recv_from(&mut buf).await {
                    Ok((n, from)) => {
                        if tx.send((local, from, buf[..n].to_vec())).await.is_err() {
                            break;
                        }
                    }
                    // Windows reports ICMP errors from earlier sends here.
                    Err(_) => tokio::time::sleep(Duration::from_millis(5)).await,
                }
            }
        }));
    }
    drop(net_tx);
    let born = Instant::now();
    let mut feed = Feed { mid: None, connected: false, started: false, frames: 0, adapt: Adapt::new(born), slow };
    let result = async {
        loop {
            let timeout = drive(&mut rtc, &sockets, &mut feed).await?;
            if !rtc.is_alive() {
                anyhow::bail!("peer connection closed");
            }
            if !feed.connected && born.elapsed() > CONNECT_TIMEOUT {
                anyhow::bail!("peer did not connect");
            }
            let wait = timeout.saturating_duration_since(Instant::now()).min(Duration::from_millis(500));
            tokio::select! {
                got = net_rx.recv() => {
                    let Some((local, from, data)) = got else { anyhow::bail!("sockets closed") };
                    let Ok(contents) = data.as_slice().try_into() else { continue };
                    let input = Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source: from, destination: local, contents });
                    if rtc.accepts(&input) {
                        rtc.handle_input(input)?;
                    }
                }
                ev = rx.recv() => match ev {
                    Ok(Ingested::Video { codec: VideoCodec::H264, pts, key, data }) => {
                        let ps = params.lock().unwrap().clone();
                        send_frame(&mut rtc, &mut feed, &ps, pts, key, &data)?
                    },
                    Ok(_) => {}
                    // Fell behind: restart at the next key frame rather than send a broken picture.
                    Err(broadcast::error::RecvError::Lagged(_)) => feed.started = false,
                    Err(broadcast::error::RecvError::Closed) => anyhow::bail!("video ingest stopped"),
                },
                _ = tokio::time::sleep(wait) => {
                    rtc.handle_input(Input::Timeout(Instant::now()))?;
                }
            }
        }
    }
    .await;
    for r in readers {
        r.abort();
    }
    tracing::info!(frames = feed.frames, "video viewer closed");
    result
}

/// Hand everything str0m has to send to the network; returns when it next needs time.
async fn drive(rtc: &mut Rtc, sockets: &[Arc<UdpSocket>], feed: &mut Feed) -> anyhow::Result<Instant> {
    loop {
        match rtc.poll_output()? {
            Output::Timeout(t) => return Ok(t),
            Output::Transmit(t) => {
                if let Some(s) = sockets.iter().find(|s| s.local_addr().is_ok_and(|a| a == t.source)) {
                    let _ = s.send_to(&t.contents, t.destination).await;
                }
            }
            Output::Event(e) => match e {
                Event::Connected => {
                    feed.connected = true;
                    tracing::info!("video viewer connected");
                }
                Event::IceConnectionStateChange(IceConnectionState::Disconnected) => rtc.disconnect(),
                Event::MediaAdded(m) if m.kind == MediaKind::Video => feed.mid = Some(m.mid),
                // The browser's picture is broken: frames until the next key frame are useless.
                Event::KeyframeRequest(_) => feed.started = false,
                Event::MediaEgressStats(s) => match feed.adapt.report(s.loss, Instant::now()) {
                    Some(Change::Reduce) => {
                        feed.slow.fetch_add(1, Ordering::SeqCst);
                        tracing::info!(loss = ?s.loss, "video viewer on key frames only");
                    }
                    Some(Change::Restore) => {
                        feed.slow.fetch_sub(1, Ordering::SeqCst);
                        // Frames after the last key frame sent refer to ones it skipped.
                        feed.started = false;
                        tracing::info!("video viewer back to full rate");
                    }
                    None => {}
                },
                _ => {}
            },
        }
    }
}

fn send_frame(rtc: &mut Rtc, feed: &mut Feed, ps: &ParamSets, pts: Option<u64>, key: bool, annexb: &[u8]) -> anyhow::Result<()> {
    let nals = split_nals(annexb);
    let has = |t: u8| nals.iter().any(|n| n.first().is_some_and(|b| b & 0x1f == t));
    let (Some(mid), true, Some(pts)) = (feed.mid, feed.connected, pts) else { return Ok(()) };
    let idr = has(5);
    if feed.adapt.key_only() && !idr {
        return Ok(());
    }
    if !feed.started {
        // A viewer can only start at an IDR with parameter sets, from this frame or kept.
        let sets = (has(7) || ps.sps.is_some()) && (has(8) || ps.pps.is_some());
        if !(key && idr && sets) {
            return Ok(());
        }
        feed.started = true;
    }
    let mut out = Vec::with_capacity(annexb.len() + 64);
    if idr && !has(7) {
        for p in [&ps.sps, &ps.pps].into_iter().flatten() {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(p);
        }
    }
    for n in &nals {
        // Access unit delimiters mean nothing in RTP.
        if n.first().is_some_and(|b| b & 0x1f == 9) {
            continue;
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(n);
    }
    let Some(writer) = rtc.writer(mid) else { return Ok(()) };
    let Some(pt) = pick_pt(writer.payload_params()) else { anyhow::bail!("the browser offered no usable H.264 format") };
    writer.write(pt, Instant::now(), MediaTime::from_90khz(pts), out)?;
    feed.frames += 1;
    Ok(())
}

/// The negotiated H.264 format: packetization mode 1 (fragmented NAL units), constrained
/// baseline preferred. Browsers decode any profile they offer, whatever the label says.
fn pick_pt<'a>(params: impl Iterator<Item = &'a str0m::format::PayloadParams>) -> Option<str0m::media::Pt> {
    let mut best = None;
    for p in params {
        let s = p.spec();
        if s.codec != Codec::H264 || s.format.packetization_mode != Some(1) {
            continue;
        }
        let score = match s.format.profile_level_id {
            Some(id) if id >> 8 == 0x42e0 => 2,
            _ => 1,
        };
        if best.is_none_or(|(_, b)| score > b) {
            best = Some((p.pt(), score));
        }
    }
    best.map(|(pt, _)| pt)
}

/// NAL units of an Annex B access unit, without their start codes.
pub fn split_nals(b: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 2 < b.len() {
        if b[i] == 0 && b[i + 1] == 0 && b[i + 2] == 1 {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (k, &(_, body)) in starts.iter().enumerate() {
        let mut end = starts.get(k + 1).map_or(b.len(), |&(sc, _)| sc);
        // A four-byte start code leaves a zero on the previous unit; trailing zeros are
        // never part of a NAL unit.
        while end > body && b[end - 1] == 0 {
            end -= 1;
        }
        if end > body {
            out.push(&b[body..end]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lossy_viewer_gets_key_frames_until_its_link_is_clean() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut a = Adapt::new(t0);
        // Small loss and missing reports change nothing.
        assert_eq!(a.report(Some(0.02), at(1)), None);
        assert_eq!(a.report(None, at(2)), None);
        assert!(!a.key_only());
        assert_eq!(a.report(Some(0.08), at(3)), Some(Change::Reduce));
        assert!(a.key_only());
        // Clean for 10 s, but loss in between restarts the count.
        assert_eq!(a.report(Some(0.0), at(4)), None);
        assert_eq!(a.report(Some(0.03), at(9)), None);
        assert_eq!(a.report(Some(0.0), at(10)), None);
        assert_eq!(a.report(Some(0.0), at(19)), None);
        assert_eq!(a.report(Some(0.0), at(20)), Some(Change::Restore));
        assert!(!a.key_only());
        // A quick relapse doubles the wait: 20 s clean this time.
        assert_eq!(a.report(Some(0.10), at(25)), Some(Change::Reduce));
        assert_eq!(a.report(Some(0.0), at(26)), None);
        assert_eq!(a.report(Some(0.0), at(45)), None);
        assert_eq!(a.report(Some(0.0), at(46)), Some(Change::Restore));
        // Doubling stops at the maximum...
        let mut b = Adapt::new(t0);
        let mut now = 0;
        for _ in 0..6 {
            now += 1;
            assert_eq!(b.report(Some(0.5), at(now)), Some(Change::Reduce));
            let start = now + 1;
            while b.report(Some(0.0), at(now + 1)).is_none() {
                now += 1;
            }
            now += 1;
            assert!(now - start <= RETRY_MAX.as_secs(), "waited {} s", now - start);
        }
        // ...and a minute at full rate forgets the relapses.
        now += 61;
        assert_eq!(b.report(Some(0.5), at(now)), Some(Change::Reduce));
        assert_eq!(b.report(Some(0.0), at(now + 1)), None);
        assert_eq!(b.report(Some(0.0), at(now + 11)), Some(Change::Restore));
    }

    #[test]
    fn nal_units_are_split_on_three_and_four_byte_start_codes() {
        let au = [0, 0, 0, 1, 0x09, 0xf0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x65, 7, 0];
        let n = split_nals(&au);
        assert_eq!(n, vec![&[0x09, 0xf0][..], &[0x67, 1, 2][..], &[0x65, 7][..]]);
        assert!(split_nals(&[1, 2, 3]).is_empty());
    }
}
