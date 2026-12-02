//! Shared helpers: ffmpeg as an independent reference (ADR 0005), and test streams.
#![allow(dead_code)]

use skywin_video::klv::{self, Klv};
use skywin_video::tsmux::{KlvForm, Muxer};
use std::path::{Path, PathBuf};
use std::process::Command;

/// ffmpeg and ffprobe, from SKYWIN_FFMPEG_DIR or the PATH. `None` (and the test prints
/// SKIPPED) when they are not installed.
pub fn ffmpeg() -> Option<(PathBuf, PathBuf)> {
    let dir = std::env::var_os("SKYWIN_FFMPEG_DIR").map(PathBuf::from);
    let tool = |name: &str| dir.as_ref().map_or_else(|| PathBuf::from(name), |d| d.join(name));
    let (f, p) = (tool("ffmpeg"), tool("ffprobe"));
    let ok = |t: &Path| Command::new(t).arg("-version").output().is_ok_and(|o| o.status.success());
    if ok(&f) && ok(&p) {
        Some((f, p))
    } else {
        eprintln!("SKIPPED: ffmpeg/ffprobe not found (set SKYWIN_FFMPEG_DIR)");
        None
    }
}

pub fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("skywin-video-{tag}-{}", skywin_proto::time::utc_us()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Real H.264 from ffmpeg: 2 s at 25 fps, 320x240, no B-frames (decode order is display
/// order), an access unit delimiter before every frame, a key frame every second.
pub fn h264_frames(ffmpeg: &Path, dir: &Path) -> Vec<Vec<u8>> {
    let out = dir.join("clip.h264");
    let st = Command::new(ffmpeg)
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=25", "-t", "2"])
        .args(["-c:v", "libx264", "-profile:v", "baseline", "-bf", "0", "-g", "25", "-x264-params", "aud=1", "-pix_fmt", "yuv420p", "-f", "h264"])
        .arg(&out)
        .status()
        .unwrap();
    assert!(st.success());
    let bytes = std::fs::read(&out).unwrap();
    split_access_units(&bytes)
}

/// Split an Annex B stream at each access unit delimiter (NAL type 9).
pub fn split_access_units(b: &[u8]) -> Vec<Vec<u8>> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 4 < b.len() {
        if b[i..i + 4] == [0, 0, 0, 1] && b[i + 4] & 0x1f == 9 {
            starts.push(i);
            i += 4;
        } else {
            i += 1;
        }
    }
    starts.push(b.len());
    starts.windows(2).map(|w| b[w[0]..w[1]].to_vec()).collect()
}

pub fn klv_for(i: u64) -> Klv {
    Klv {
        timestamp_us: Some(1_764_000_000_000_000 + i * 40_000),
        platform_heading_deg: Some(90.0),
        platform_pitch_deg: Some(0.0),
        platform_roll_deg: Some(0.0),
        sensor_lat: Some(8.98 + i as f64 * 1e-5),
        sensor_lon: Some(38.75),
        sensor_alt_m: Some(2500.0),
        sensor_rel_azimuth_deg: Some(0.0),
        sensor_rel_elevation_deg: Some(-45.0),
        hfov_deg: Some(40.0),
        vfov_deg: Some(30.0),
        ..Default::default()
    }
}

/// A transport stream: tables every second, each frame followed by its KLV packet.
pub fn mux(frames: &[Vec<u8>], form: KlvForm) -> Vec<u8> {
    let mut m = Muxer::new(form);
    let mut out = Vec::new();
    for (i, f) in frames.iter().enumerate() {
        let pts = 90_000 + i as u64 * 3600;
        if i % 25 == 0 {
            out.extend(m.tables());
        }
        out.extend(m.video(pts, f));
        out.extend(m.klv(pts, &klv::encode(&klv_for(i as u64))));
    }
    out
}
