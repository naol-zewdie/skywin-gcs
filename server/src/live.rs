//! Live relay for remote viewers (plan section 9, "Operations center and remote viewing"):
//! stations stream their snapshot and their payload's video here (`skywin_proto::live`), and
//! operations-centre users watch them without reaching the stations. Read-only: nothing here
//! can send a command to a station or an aircraft.
//!
//! The video is forwarded over WebRTC with the same pass-through and per-viewer adaptation as
//! on the stations. A station sends video only while someone here watches it
//! (`GET /api/sync/live/wanted`), so an idle uplink carries no video.

use serde::Deserialize;
use serde_json::{json, Value};
use skywin_proto::live::LiveFrame;
use skywin_video::ingest::Event;
use skywin_video::ts::VideoCodec;
use skywin_video::webrtc::{LiveView, Refusal};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

/// `live:` in the server config.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct LiveConfig {
    /// Addresses offered to browsers for video (the server's ZeroTier/WireGuard address).
    /// Empty: loopback plus the address of the interface with the default route.
    #[serde(default)]
    pub webrtc_ips: Vec<IpAddr>,
    /// UDP ports for video, [first, last], when only those are open (a container's published
    /// range). Without it any free port is used.
    #[serde(default)]
    pub udp_ports: Option<[u16; 2]>,
}

/// A viewer who has just asked for video counts as watching for this long, so the station
/// starts sending before the viewer's connection completes.
const ASKED_HOLD: Duration = Duration::from_secs(15);

struct Feed {
    tx: broadcast::Sender<Event>,
    view: LiveView,
    asked: Option<Instant>,
}

#[derive(Default)]
struct StationLive {
    /// The latest snapshot (`Snapshot` as the station's own clients get it).
    snapshot: Option<Arc<Value>>,
    at_utc_ms: u64,
    /// Uploads open now (a reconnect may briefly overlap the old one).
    uploads: u32,
    video: HashMap<u8, Feed>,
}

pub struct Hub {
    cfg: LiveConfig,
    stations: Mutex<HashMap<String, StationLive>>,
}

impl Hub {
    pub fn new(cfg: LiveConfig) -> Self {
        Self { cfg, stations: Mutex::new(HashMap::new()) }
    }

    pub fn upload_started(&self, station: &str) {
        self.stations.lock().unwrap().entry(station.into()).or_default().uploads += 1;
    }

    pub fn upload_ended(&self, station: &str) {
        if let Some(s) = self.stations.lock().unwrap().get_mut(station) {
            s.uploads = s.uploads.saturating_sub(1);
        }
    }

    pub fn frame(&self, station: &str, f: LiveFrame) {
        match f {
            LiveFrame::Snapshot(json) => {
                let Ok(mut v) = serde_json::from_slice::<Value>(&json) else { return };
                let snap = v["snapshot"].take();
                if snap.is_object() {
                    let mut st = self.stations.lock().unwrap();
                    let s = st.entry(station.into()).or_default();
                    s.snapshot = Some(Arc::new(snap));
                    s.at_utc_ms = skywin_proto::time::utc_ms();
                }
            }
            LiveFrame::Video { aircraft, key, pts, data } => {
                let mut st = self.stations.lock().unwrap();
                let feed = self.feed(st.entry(station.into()).or_default(), aircraft);
                // No receivers is fine: nobody watches yet.
                let _ = feed.tx.send(Event::Video { codec: VideoCodec::H264, pts, key, data: Arc::new(data) });
            }
        }
    }

    fn feed<'a>(&self, s: &'a mut StationLive, aircraft: u8) -> &'a mut Feed {
        s.video.entry(aircraft).or_insert_with(|| {
            let (tx, _) = broadcast::channel(256);
            let ports = self.cfg.udp_ports.map(|[a, b]| (a, b));
            Feed { view: LiveView::new(tx.clone(), &self.cfg.webrtc_ips, ports), tx, asked: None }
        })
    }

    /// Aircraft of this station someone is watching (or has just asked to).
    pub fn wanted(&self, station: &str) -> Vec<u8> {
        let st = self.stations.lock().unwrap();
        let Some(s) = st.get(station) else { return vec![] };
        let mut out: Vec<u8> = s
            .video
            .iter()
            .filter(|(_, f)| f.view.viewers() > 0 || f.asked.is_some_and(|t| t.elapsed() < ASKED_HOLD))
            .map(|(a, _)| *a)
            .collect();
        out.sort();
        out
    }

    /// Answer a viewer's WebRTC offer for one station's aircraft.
    pub async fn offer(&self, station: &str, aircraft: u8, sdp: &str) -> Result<String, Refusal> {
        // Clone the view to answer outside the lock (the answer binds sockets).
        let view = {
            let mut st = self.stations.lock().unwrap();
            let Some(s) = st.get_mut(station).filter(|s| s.uploads > 0) else {
                return Err(("not_live", format!("station {station} is not sending live data")));
            };
            let feed = self.feed(s, aircraft);
            feed.asked = Some(Instant::now());
            feed.view.clone()
        };
        view.answer(sdp).await
    }

    /// Every station heard from since the server started, newest snapshot first.
    pub fn list(&self) -> Value {
        let now = skywin_proto::time::utc_ms();
        let st = self.stations.lock().unwrap();
        let mut rows: Vec<(&String, &StationLive)> = st.iter().collect();
        rows.sort_by(|a, b| b.1.at_utc_ms.cmp(&a.1.at_utc_ms).then(a.0.cmp(b.0)));
        let stations: Vec<Value> = rows
            .into_iter()
            .map(|(name, s)| {
                let video: HashMap<String, Value> =
                    s.video.iter().map(|(a, f)| (a.to_string(), json!({ "viewers": f.view.viewers(), "slow": f.view.slow_viewers() }))).collect();
                json!({
                    "station": name,
                    "connected": s.uploads > 0,
                    "age_ms": s.snapshot.as_ref().map(|_| now.saturating_sub(s.at_utc_ms)),
                    "snapshot": s.snapshot.as_deref(),
                    "relay": video,
                })
            })
            .collect();
        json!({ "stations": stations })
    }
}
