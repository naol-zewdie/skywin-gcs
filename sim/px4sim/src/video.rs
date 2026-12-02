//! Simulated payload video: MPEG-TS over UDP at 25 frames a second, H.264 from a clip (or
//! synthetic frames), with MISB ST 0601 KLV built from the simulated aircraft and gimbal, as a
//! real ISR payload sends it (ADR 0005).

use crate::{Faults, VehicleSim};
use skywin_video::geo::{euler, mul, rotation, transpose, Camera, Flat, Lla};
use skywin_video::klv::{self, Klv};
use skywin_video::pose::KLV_SIGMA;
use skywin_video::tsmux::{access_units, KlvForm, Muxer};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::UdpSocket;

#[derive(Debug, Clone)]
pub struct SimVideo {
    /// Where the core listens for video (UDP).
    pub target: String,
    /// H.264 Annex B file with an access unit delimiter per frame (ffmpeg: `-x264-params
    /// aud=1 -f h264`). Without one, synthetic frames carry no picture.
    pub clip: Option<PathBuf>,
    pub hfov_deg: f64,
    pub vfov_deg: f64,
    pub klv_form: KlvForm,
    /// Send KLV at all (off: the core must fall back to the telemetry pose).
    pub klv: bool,
}

impl Default for SimVideo {
    fn default() -> Self {
        Self { target: "127.0.0.1:5600".into(), clip: None, hfov_deg: 48.0, vfov_deg: 27.0, klv_form: KlvForm::Sync, klv: true }
    }
}

/// Where the simulated aircraft is, for the KLV.
#[derive(Clone, Copy)]
pub(crate) struct Home {
    pub lat: f64,
    pub lon: f64,
    pub alt_amsl: f64,
    pub system_id: u8,
}

pub(crate) async fn run(cfg: SimVideo, home: Home, vehicle: Arc<Mutex<VehicleSim>>, faults: Arc<Mutex<Faults>>) -> std::io::Result<()> {
    let frames = match &cfg.clip {
        Some(p) => {
            let f = access_units(&std::fs::read(p)?);
            if f.is_empty() {
                return Err(std::io::Error::other(format!("{}: no access unit delimiters (encode with aud=1)", p.display())));
            }
            f
        }
        None => synthetic_frames(),
    };
    let sock = UdpSocket::bind("127.0.0.1:0").await?;
    let target = tokio::net::lookup_host(&cfg.target).await?.next().ok_or_else(|| std::io::Error::other("cannot resolve video target"))?;
    let mut mux = Muxer::new(cfg.klv_form);
    let mut iv = tokio::time::interval(Duration::from_millis(40));
    let mut n: u64 = 0;
    loop {
        iv.tick().await;
        let pts = 90_000 + n * 3600;
        let mut out = Vec::new();
        if n.is_multiple_of(25) {
            out.extend(mux.tables());
        }
        out.extend(mux.video(pts, &frames[(n as usize) % frames.len()]));
        if cfg.klv && !faults.lock().unwrap().klv_off {
            let k = { klv_now(&cfg, home, &vehicle.lock().unwrap()) };
            out.extend(mux.klv(pts, &klv::encode(&k)));
        }
        for d in out.chunks(7 * 188) {
            let _ = sock.send_to(d, target).await;
        }
        n += 1;
    }
}

/// The KLV a payload on this aircraft would send now. The gimbal is stabilised: its pitch is
/// from the horizon and its yaw from the nose, so the angles relative to the airframe come
/// from taking the airframe's attitude back out.
pub(crate) fn klv_now(cfg: &SimVideo, home: Home, v: &VehicleSim) -> Klv {
    let lat = home.lat + v.n as f64 / 111_320.0;
    let lon = home.lon + v.e as f64 / (111_320.0 * home.lat.to_radians().cos());
    let alt = home.alt_amsl + v.up as f64;
    let (heading, pitch, roll) = ((v.yaw as f64).to_degrees(), (v.pitch as f64).to_degrees(), (v.roll as f64).to_degrees());
    let body = rotation(heading, pitch, roll);
    let cam = rotation(heading + v.gimbal.1 as f64, v.gimbal.0 as f64, 0.0);
    let (az, el, rroll) = euler(&mul(&transpose(&body), &cam));
    let mut k = Klv {
        timestamp_us: Some(skywin_proto::time::utc_us()),
        platform_designation: Some(format!("SIM-{}", home.system_id)),
        image_source_sensor: Some("EO".into()),
        platform_heading_deg: Some(heading.rem_euclid(360.0)),
        platform_pitch_deg: Some(pitch),
        platform_roll_deg: Some(roll),
        sensor_lat: Some(lat),
        sensor_lon: Some(lon),
        sensor_alt_m: Some(alt),
        hfov_deg: Some(cfg.hfov_deg),
        vfov_deg: Some(cfg.vfov_deg),
        sensor_rel_azimuth_deg: Some(az.rem_euclid(360.0)),
        sensor_rel_elevation_deg: Some(el),
        sensor_rel_roll_deg: Some(rroll.rem_euclid(360.0)),
        ls_version: Some(19),
        ..Default::default()
    };
    // The payload's own frame centre, over level ground at home height.
    let camera = Camera { pos: Lla { lat, lon, alt_m: alt }, to_ned: cam, hfov_deg: cfg.hfov_deg, vfov_deg: cfg.vfov_deg, sigma: KLV_SIGMA };
    if let Ok(p) = camera.intersect(0.5, 0.5, &Flat { elevation_m: home.alt_amsl, sigma_m: 0.0 }) {
        k.frame_center_lat = Some(p.lat);
        k.frame_center_lon = Some(p.lon);
        k.frame_center_elev_m = Some(p.alt_m);
        k.slant_range_m = Some(p.slant_range_m);
    }
    k
}

/// Frames with no picture: an IDR with parameter sets every second, slices in between.
fn synthetic_frames() -> Vec<Vec<u8>> {
    (0..25)
        .map(|i| {
            let mut f = vec![0, 0, 0, 1, 0x09, 0xf0];
            if i == 0 {
                f.extend_from_slice(&[0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x1e, 0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80, 0, 0, 0, 1, 0x65]);
                f.extend(std::iter::repeat_n(0x88, 6000));
            } else {
                f.extend_from_slice(&[0, 0, 0, 1, 0x41]);
                f.extend(std::iter::repeat_n(0x9a, 1500));
            }
            f
        })
        .collect()
}
