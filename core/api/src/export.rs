//! The replay export package (plan section 9, VI-04): when a record's video recording stops,
//! a manifest is written next to it that ties the video to the record's flight log, so
//! FlightLens can replay them together with no manual sync.
//!
//! The package is four files in the records folder, named after the record:
//! - `<record>-video.ts`: the stream exactly as the payload sent it;
//! - `<record>-video.index.jsonl`: KLV, clock and bookmark lines (see `skywin_video::ingest`);
//! - `<record>.tlog`: the flight log, every frame prefixed with its UTC time;
//! - `<record>-video.export.json`: this manifest.
//!
//! A recording starts wherever the stream is when the record opens. If the payload sends its
//! H.264 parameter sets (SPS, PPS) only now and then, the first frames of the file cannot be
//! decoded on their own, and a payload that sends them only at start-up leaves none in the
//! file at all. The file stays exactly as received, so the manifest carries the latest
//! parameter sets instead: a player puts them in front of the first key frame.
//!
//! Both the video clock points and the flight log are stamped with the station's UTC clock,
//! so the offset between them is known from the files, not estimated. The clock points are
//! arrival times: they include the video link's delay (tens of milliseconds on a local link).

use serde_json::{json, Value};
use skywin_proto::api::Bookmark;
use skywin_video::pose::Optics;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

pub const FORMAT: &str = "skywin-video-export";
pub const VERSION: u32 = 1;

/// Build the manifest. Fails only when the recording's own files cannot be read.
#[allow(clippy::too_many_arguments)]
pub fn manifest(
    record: &str,
    aircraft: u8,
    ts: &Path,
    index: &Path,
    flight_log: Option<&Path>,
    bookmarks: &[Bookmark],
    optics: Optics,
    parameter_sets: Option<&[u8]>,
) -> anyhow::Result<Value> {
    let clock = clock_points(index)?;
    let log_start = flight_log.and_then(|p| tlog_start_utc_ms(p).ok().flatten());
    let video_start = clock.first().map(|c| c.1);
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
    Ok(json!({
        "format": FORMAT,
        "version": VERSION,
        "record": record,
        "aircraft": aircraft,
        "video": {
            "file": name(ts),
            "container": "mpegts",
            "index": name(index),
            "bytes": std::fs::metadata(ts).map(|m| m.len()).unwrap_or(0),
            "hfov_deg": optics.hfov_deg,
            "vfov_deg": optics.vfov_deg,
            // Annex B (start codes included), hex: the latest SPS and PPS seen on the stream.
            "h264_parameter_sets": parameter_sets.map(hex::encode),
        },
        "clock": {
            "pts_hz": 90_000,
            "rule": "utc_ms = p.utc_ms + (pts - p.pts) / 90, with p the nearest point at or before pts",
            "start_utc_ms": video_start,
            "points": clock.iter().map(|(pts, utc)| json!({"pts": pts, "utc_ms": utc})).collect::<Vec<_>>(),
        },
        "flight_log": flight_log.map(|p| json!({
            "file": name(p),
            "format": "tlog",
            "time": "each MAVLink frame is preceded by its UTC time in microseconds (64-bit big-endian)",
            "start_utc_ms": log_start,
        })),
        // Where the video starts in the flight log: positive when the video starts later.
        "video_offset_ms": match (video_start, log_start) {
            (Some(v), Some(l)) => Some(v as i64 - l as i64),
            _ => None,
        },
        "bookmarks": bookmarks,
    }))
}

/// (pts, utc_ms) from the index's clock lines, in file order.
pub fn clock_points(index: &Path) -> anyhow::Result<Vec<(u64, u64)>> {
    let mut out = Vec::new();
    for line in BufReader::new(std::fs::File::open(index)?).lines() {
        let line = line?;
        if !line.contains("\"clock\"") {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(&line)
            && v["t"] == "clock"
            && let (Some(pts), Some(utc)) = (v["pts"].as_u64(), v["utc_ms"].as_u64())
        {
            out.push((pts, utc));
        }
    }
    Ok(out)
}

/// UTC time of the flight log's first frame, from its 8-byte time prefix.
pub fn tlog_start_utc_ms(path: &Path) -> std::io::Result<Option<u64>> {
    let mut b = [0u8; 8];
    let mut f = std::fs::File::open(path)?;
    match f.read_exact(&mut b) {
        Ok(()) => Ok(Some(u64::from_be_bytes(b) / 1000)),
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(None),
        Err(e) => Err(e),
    }
}
