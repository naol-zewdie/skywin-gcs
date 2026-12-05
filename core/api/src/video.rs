//! The payload's video in the core (plan section 9, ADR 0005): ingest from the payload, the
//! camera pose (KLV when fresh, else telemetry), the footprint and frame centre in every
//! snapshot, click-to-geolocate, and recording tied to the mission record.

use serde::Deserialize;
use serde_json::json;
use skywin_proto::api::{AircraftState, Bookmark, Freshness, GeoPoint, KlvReadout, VideoState};
use skywin_video::geo::{Flat, GeoError, GroundPoint, Terrain};
use skywin_video::hgt::HgtTerrain;
use skywin_video::ingest::Ingest;
use skywin_video::klv::Klv;
use skywin_video::pose::{Optics, Pose, PoseSource};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// `video:` in the station config.
#[derive(Debug, Clone, Deserialize)]
pub struct VideoConfig {
    /// UDP address the payload sends MPEG-TS to, e.g. 0.0.0.0:5600.
    pub listen: String,
    /// The aircraft carrying this payload.
    #[serde(default = "default_aircraft")]
    pub aircraft: u8,
    /// Camera fields of view, for the telemetry pose when KLV does not give them.
    pub hfov_deg: f64,
    pub vfov_deg: f64,
    /// Record the stream into each mission record of this aircraft.
    #[serde(default = "default_true")]
    pub record: bool,
    /// Ground model for the footprint and geolocation. Without one there is no ground point:
    /// Skywin never assumes the ground's height.
    #[serde(default)]
    pub terrain: Option<TerrainConfig>,
    /// Addresses offered to browsers for the live view. Empty: loopback plus the address of
    /// the interface with the default route. Set it when the station has several networks.
    #[serde(default)]
    pub webrtc_ips: Vec<std::net::IpAddr>,
}

/// `terrain: {kind: flat, elevation_m: 2355, sigma_m: 10}`.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TerrainConfig {
    /// Level ground at one height (metres above mean sea level), chosen by the operator for
    /// flat operating areas. `sigma_m`: how far the real ground may differ (one standard
    /// deviation), included in every accuracy radius.
    Flat { elevation_m: f64, sigma_m: f64 },
    /// SRTM-style `.hgt` height tiles in one folder (NF-05), named like `N08E038.hgt`.
    /// `sigma_m`: the model's height error, one standard deviation (about 8 m for SRTM and
    /// Copernicus 30 m tiles on open ground; more in steep or wooded terrain).
    Hgt { dir: std::path::PathBuf, sigma_m: f64 },
}

fn default_aircraft() -> u8 {
    1
}
fn default_true() -> bool {
    true
}

/// KLV older than this is not used for the pose; the telemetry pose takes over.
const KLV_FRESH_MS: u64 = 1_500;
/// Video older than this is shown as stale.
const VIDEO_STALE_MS: u64 = 2_000;

pub struct Video {
    pub cfg: VideoConfig,
    pub ingest: Arc<Ingest>,
    pub live: crate::webrtc::LiveView,
    /// Bookmarks of the current recording; cleared when a recording starts.
    bookmarks: Mutex<Vec<Bookmark>>,
    terrain: Option<Box<dyn Terrain + Send + Sync>>,
}

/// `video:` as one payload (a map) or several (a list); absent or null is none.
pub fn one_or_many<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<VideoConfig>, D::Error> {
    use serde::de::Error;
    // Through a plain value, so a mistake in a field is reported as such.
    match serde_yaml::Value::deserialize(d)? {
        serde_yaml::Value::Null => Ok(vec![]),
        v @ serde_yaml::Value::Sequence(_) => serde_yaml::from_value(v).map_err(D::Error::custom),
        v => serde_yaml::from_value(v).map(|one| vec![one]).map_err(D::Error::custom),
    }
}

/// Each payload valid, at most one per aircraft (an aircraft's footprint, recording and
/// bookmarks come from one camera), and each on its own UDP port.
pub fn validate_all(videos: &[VideoConfig]) -> anyhow::Result<()> {
    for (i, v) in videos.iter().enumerate() {
        v.validate()?;
        if videos[..i].iter().any(|w| w.aircraft == v.aircraft) {
            anyhow::bail!("video: aircraft {} has more than one payload; one video entry per aircraft", v.aircraft);
        }
        let port = |c: &VideoConfig| c.listen.parse::<std::net::SocketAddr>().ok().map(|a| a.port()).filter(|p| *p != 0);
        if port(v).is_some() && videos[..i].iter().any(|w| port(w) == port(v)) {
            anyhow::bail!("video: aircraft {} listens on a UDP port another payload already uses", v.aircraft);
        }
    }
    Ok(())
}

impl VideoConfig {
    pub fn validate(&self) -> anyhow::Result<()> {
        self.listen.parse::<std::net::SocketAddr>().map_err(|e| anyhow::anyhow!("video.listen {}: {e}", self.listen))?;
        if !(0.1..179.0).contains(&self.hfov_deg) || !(0.1..179.0).contains(&self.vfov_deg) {
            anyhow::bail!("video: hfov_deg and vfov_deg must be between 0.1 and 179 degrees");
        }
        if let Some(TerrainConfig::Flat { elevation_m, sigma_m }) = &self.terrain
            && (!(-500.0..9000.0).contains(elevation_m) || !(0.0..1000.0).contains(sigma_m))
        {
            anyhow::bail!("video.terrain.flat: elevation_m or sigma_m out of range");
        }
        if let Some(TerrainConfig::Hgt { sigma_m, .. }) = &self.terrain
            && !(0.0..1000.0).contains(sigma_m)
        {
            anyhow::bail!("video.terrain.hgt: sigma_m out of range");
        }
        Ok(())
    }
}

impl Video {
    /// Bind the UDP port and start receiving.
    pub async fn start(cfg: VideoConfig) -> anyhow::Result<Self> {
        let sock = tokio::net::UdpSocket::bind(&cfg.listen).await.map_err(|e| anyhow::anyhow!("video: listen on udp {}: {e}", cfg.listen))?;
        let addr = sock.local_addr()?;
        let ingest = Ingest::new(&addr.to_string());
        tokio::spawn(ingest.clone().run(sock));
        let terrain: Option<Box<dyn Terrain + Send + Sync>> = match &cfg.terrain {
            Some(TerrainConfig::Flat { elevation_m, sigma_m }) => Some(Box::new(Flat { elevation_m: *elevation_m, sigma_m: *sigma_m })),
            Some(TerrainConfig::Hgt { dir, sigma_m }) => {
                let (dir, sigma) = (dir.clone(), *sigma_m);
                let t = tokio::task::spawn_blocking(move || HgtTerrain::load(&dir, sigma))
                    .await?
                    .map_err(|e| anyhow::anyhow!("video.terrain.hgt: {e}"))?;
                tracing::info!(tiles = ?t.corners(), "elevation tiles loaded");
                Some(Box::new(t))
            }
            None => None,
        };
        tracing::info!(listen = %addr, aircraft = cfg.aircraft, terrain = cfg.terrain.is_some(), "video ingest on");
        let live = crate::webrtc::LiveView::new(ingest.sender(), &cfg.webrtc_ips, None);
        Ok(Self { cfg, ingest, live, bookmarks: Mutex::new(Vec::new()), terrain })
    }

    fn optics(&self) -> Optics {
        Optics { hfov_deg: self.cfg.hfov_deg, vfov_deg: self.cfg.vfov_deg }
    }

    /// KLV when fresh and complete, else telemetry.
    pub fn pose(&self, a: &AircraftState, now_utc_ms: u64) -> Option<Pose> {
        let klv = {
            let st = self.ingest.status.lock().unwrap();
            st.latest_klv.clone().filter(|_| st.latest_klv_utc_ms.is_some_and(|t| now_utc_ms.saturating_sub(t) <= KLV_FRESH_MS))
        };
        klv.and_then(|k| Pose::from_klv(&k, Some(self.optics()))).or_else(|| Pose::from_telemetry(a, self.optics()))
    }

    /// The video part of this aircraft's snapshot.
    pub fn state(&self, a: &AircraftState, now_utc_ms: u64) -> VideoState {
        let st = self.ingest.status.lock().unwrap().clone();
        let age = st.last_packet_utc_ms.map(|t| now_utc_ms.saturating_sub(t));
        let mut v = VideoState {
            freshness: Freshness { age_ms: age, stale: age.is_none_or(|a| a > VIDEO_STALE_MS) },
            codec: st.codec.map(|c| match c {
                skywin_video::ts::VideoCodec::H264 => "h264".into(),
                skywin_video::ts::VideoCodec::H265 => "h265".into(),
                skywin_video::ts::VideoCodec::Other(t) => format!("stream type 0x{t:02x}"),
            }),
            kbps: st.kbps as f32,
            frames: st.frames,
            errors: st.cc_errors + st.klv_errors,
            klv: st.klv_stream,
            recording: st.recording.is_some(),
            viewers: self.live.viewers() as u32,
            viewers_slow: self.live.slow_viewers() as u32,
            bookmarks: self.bookmarks.lock().unwrap().clone(),
            readout: st.latest_klv.as_ref().filter(|_| st.latest_klv_utc_ms.is_some_and(|t| now_utc_ms.saturating_sub(t) <= KLV_FRESH_MS)).map(readout),
            ..Default::default()
        };
        let Some(pose) = self.pose(a, now_utc_ms) else { return v };
        v.pose_source = Some(source(pose.source).into());
        let Some(terrain) = self.terrain.as_deref() else {
            v.center_problem = Some("no terrain data configured".into());
            return v;
        };
        let fp = pose.camera.footprint(terrain);
        v.footprint = fp.corners.iter().map(|c| c.map(|(lat, lon)| [lat, lon])).collect();
        match pose.camera.geolocate(0.5, 0.5, terrain) {
            Ok(p) => v.center = Some(geo_point(&p)),
            Err(e) => v.center_problem = Some(e.to_string()),
        }
        v
    }

    /// Click-to-geolocate. Errors are (code, message) for the reply.
    pub fn geolocate(&self, a: &AircraftState, u: f64, v: f64, now_utc_ms: u64) -> Result<(GeoPoint, &'static str), (&'static str, String)> {
        if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
            return Err(("bad_request", "the point must be inside the frame (u and v from 0 to 1)".into()));
        }
        let pose = self.pose(a, now_utc_ms).ok_or(("no_pose", "no camera pose: no fresh KLV, and the telemetry pose lacks position, attitude or gimbal angles".to_string()))?;
        let terrain = self.terrain.as_deref().ok_or(("no_terrain", "no terrain data configured, so no ground point is given".to_string()))?;
        match pose.camera.geolocate(u, v, terrain) {
            Ok(p) => Ok((geo_point(&p), source(pose.source))),
            Err(e) => Err((
                match e {
                    GeoError::NearHorizon => "near_horizon",
                    GeoError::NoIntersection => "no_intersection",
                    GeoError::TerrainUnknown => "no_terrain",
                    GeoError::TooUncertain => "too_uncertain",
                },
                e.to_string(),
            )),
        }
    }

    /// Start recording into the record's folder, if this record's aircraft carries the payload.
    pub fn start_recording(&self, records_dir: &Path, record: &str, aircraft: u8) -> Option<String> {
        if !self.cfg.record || aircraft != self.cfg.aircraft {
            return None;
        }
        let base = records_dir.join(format!("{record}-video"));
        match self.ingest.start_recording(&base) {
            Ok(()) => {
                self.bookmarks.lock().unwrap().clear();
                Some(base.with_extension("ts").display().to_string())
            }
            Err(e) => {
                tracing::warn!(error = %e, record, "video recording not started");
                None
            }
        }
    }

    /// Bookmark the video now: time, frame, and what the camera sees. Written to the
    /// recording's index when recording.
    pub fn add_bookmark(&self, a: &AircraftState, by: String, note: String, tag: Option<String>, now_utc_ms: u64) -> Bookmark {
        let st = self.state(a, now_utc_ms);
        let pts = self.ingest.status.lock().unwrap().last_pts.filter(|_| !st.freshness.stale);
        let mut list = self.bookmarks.lock().unwrap();
        let b = Bookmark {
            id: list.iter().map(|b| b.id).max().unwrap_or(0) + 1,
            aircraft: self.cfg.aircraft,
            t_utc_ms: now_utc_ms,
            pts,
            by,
            note,
            tag,
            center: st.center,
            footprint: st.footprint,
            pose_source: st.pose_source,
        };
        let mut line = serde_json::to_value(&b).expect("serialisable");
        line["t"] = json!("bookmark");
        line["utc_ms"] = json!(now_utc_ms);
        self.ingest.index_line(&line);
        list.push(b.clone());
        b
    }

    /// Stop the recording if it belongs to this record, and write the replay export manifest
    /// next to it (VI-04). `flight_log`: the record's flight log, for the time offset.
    pub fn stop_recording(&self, record: &str, flight_log: Option<&Path>) -> Option<StoppedRecording> {
        let ours = self.ingest.status.lock().unwrap().recording.as_deref().is_some_and(|p| p.contains(&format!("{record}-video")));
        if !ours {
            return None;
        }
        let r = self.ingest.stop_recording()?;
        let bookmarks = self.bookmarks.lock().unwrap().clone();
        let manifest = r.ts_path.with_extension("export.json");
        let sets = self.live.parameter_sets();
        let m = crate::export::manifest(record, self.cfg.aircraft, &r.ts_path, &r.index_path, flight_log, &bookmarks, self.optics(), sets.as_deref());
        let manifest = match m.and_then(|m| Ok(std::fs::write(&manifest, serde_json::to_vec_pretty(&m)?)?)) {
            Ok(()) => Some(manifest),
            Err(e) => {
                tracing::warn!(error = %e, record, "video export manifest not written");
                None
            }
        };
        Some(StoppedRecording { ts_path: r.ts_path, bytes: r.bytes, bookmarks: bookmarks.len(), manifest })
    }
}

pub struct StoppedRecording {
    pub ts_path: PathBuf,
    pub bytes: u64,
    pub bookmarks: usize,
    pub manifest: Option<PathBuf>,
}


fn source(s: PoseSource) -> &'static str {
    match s {
        PoseSource::Klv => "klv",
        PoseSource::Telemetry => "telemetry",
    }
}

fn geo_point(p: &GroundPoint) -> GeoPoint {
    GeoPoint { lat: p.lat, lon: p.lon, alt_m: p.alt_m as f32, slant_range_m: p.slant_range_m as f32, accuracy_m: p.accuracy_m as f32 }
}

fn readout(k: &Klv) -> KlvReadout {
    let f = |v: Option<f64>| v.map(|x| x as f32);
    KlvReadout {
        utc_ms: k.timestamp_us.map(|t| t / 1000),
        platform: k.platform_designation.clone(),
        mission: k.mission_id.clone(),
        sensor_alt_m: f(k.sensor_alt_m),
        rel_azimuth_deg: f(k.sensor_rel_azimuth_deg),
        rel_elevation_deg: f(k.sensor_rel_elevation_deg),
        hfov_deg: f(k.hfov_deg),
        vfov_deg: f(k.vfov_deg),
        slant_range_m: f(k.slant_range_m),
        target_width_m: f(k.target_width_m),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documented_config_parses() {
        let c: VideoConfig = serde_yaml::from_str(
            "listen: 0.0.0.0:5600
aircraft: 1
hfov_deg: 48
vfov_deg: 27
terrain: {kind: flat, elevation_m: 2355, sigma_m: 10}
webrtc_ips: [192.168.1.20]
",
        )
        .unwrap();
        c.validate().unwrap();
        assert!(matches!(c.terrain, Some(TerrainConfig::Flat { elevation_m, .. }) if elevation_m == 2355.0));
        assert!(c.record && c.webrtc_ips.len() == 1);
        let c: VideoConfig = serde_yaml::from_str("listen: 0.0.0.0:5600
hfov_deg: 48
vfov_deg: 27
terrain: {kind: hgt, dir: data/elevation, sigma_m: 8}
").unwrap();
        c.validate().unwrap();
        assert!(matches!(&c.terrain, Some(TerrainConfig::Hgt { dir, sigma_m }) if dir.ends_with("elevation") && *sigma_m == 8.0));
    }
}
