//! Video ingest (ADR 0005): MPEG-TS over UDP from the payload. Every datagram is demuxed, the
//! status for the operator is kept current, frames and KLV go out to subscribers (live view),
//! and while recording the datagrams are written to disk exactly as received, next to a
//! metadata index.
//!
//! The index (`<name>.index.jsonl`) has one JSON object per line:
//! - `{"t":"klv","pts":…,"utc_ms":…,"klv":{…}}` for every KLV packet (decoded; `utc_ms` is the
//!   arrival time, `klv.timestamp_us` the payload's own time);
//! - `{"t":"clock","pts":…,"utc_ms":…}` about once a second, tying video presentation times to
//!   UTC, so a replay can line the video up with the flight log without manual sync;
//! - `{"t":"bookmark",…}` lines are added by the caller.

use crate::klv::{self, Klv};
use crate::ts::{Demuxer, Unit, VideoCodec};
use serde::Serialize;
use serde_json::json;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::net::UdpSocket;
use tokio::sync::broadcast;

/// The operator's view of the video link.
#[derive(Debug, Clone, Default, Serialize)]
pub struct VideoStatus {
    /// UDP address the core listens on.
    pub listen: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_packet_utc_ms: Option<u64>,
    pub codec: Option<VideoCodec>,
    /// True once the stream announces KLV.
    pub klv_stream: bool,
    /// Received over the last second.
    pub kbps: f64,
    pub frames: u64,
    pub key_frames: u64,
    /// Presentation time (90 kHz) of the latest frame: where a bookmark points in the video.
    pub last_pts: Option<u64>,
    pub klv_packets: u64,
    /// KLV packets that failed to decode (checksum, truncation).
    pub klv_errors: u64,
    pub cc_errors: u64,
    pub latest_klv: Option<Klv>,
    /// Arrival time of `latest_klv`.
    pub latest_klv_utc_ms: Option<u64>,
    pub recording: Option<String>,
}

/// What subscribers (the live view) receive.
#[derive(Debug, Clone)]
pub enum Event {
    Video { codec: VideoCodec, pts: Option<u64>, key: bool, data: Arc<Vec<u8>> },
    Klv { pts: Option<u64>, klv: Box<Klv> },
}

struct Recorder {
    ts: BufWriter<File>,
    index: BufWriter<File>,
    path: PathBuf,
    bytes: u64,
    last_clock_utc_ms: u64,
}

/// Summary of a finished recording.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Recording {
    pub ts_path: PathBuf,
    pub index_path: PathBuf,
    pub bytes: u64,
}

pub struct Ingest {
    pub status: Mutex<VideoStatus>,
    recorder: Mutex<Option<Recorder>>,
    events: broadcast::Sender<Event>,
}

impl Ingest {
    pub fn new(listen: &str) -> Arc<Self> {
        let (events, _) = broadcast::channel(256);
        Arc::new(Self { status: Mutex::new(VideoStatus { listen: listen.into(), ..Default::default() }), recorder: Mutex::new(None), events })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    /// The broadcast itself, for forwarders that subscribe per viewer.
    pub fn sender(&self) -> broadcast::Sender<Event> {
        self.events.clone()
    }

    /// Start writing `<base>.ts` and `<base>.index.jsonl`. A recording already running is
    /// finished first.
    pub fn start_recording(&self, base: &Path) -> std::io::Result<()> {
        if let Some(dir) = base.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let ts_path = base.with_extension("ts");
        let rec = Recorder {
            ts: BufWriter::new(File::create(&ts_path)?),
            index: BufWriter::new(File::create(base.with_extension("index.jsonl"))?),
            path: base.to_path_buf(),
            bytes: 0,
            last_clock_utc_ms: 0,
        };
        let _ = self.stop_recording();
        *self.recorder.lock().unwrap() = Some(rec);
        self.status.lock().unwrap().recording = Some(ts_path.display().to_string());
        Ok(())
    }

    pub fn stop_recording(&self) -> Option<Recording> {
        let mut rec = self.recorder.lock().unwrap().take()?;
        let _ = rec.ts.flush();
        let _ = rec.index.flush();
        self.status.lock().unwrap().recording = None;
        Some(Recording { ts_path: rec.path.with_extension("ts"), index_path: rec.path.with_extension("index.jsonl"), bytes: rec.bytes })
    }

    /// Add a line to the running recording's index (bookmarks). False when not recording.
    pub fn index_line(&self, v: &serde_json::Value) -> bool {
        let mut g = self.recorder.lock().unwrap();
        let Some(r) = g.as_mut() else { return false };
        writeln!(r.index, "{v}").is_ok()
    }

    /// Receive until the socket fails. Each datagram is handled before the next is read, so
    /// nothing here may block for long.
    pub async fn run(self: Arc<Self>, socket: UdpSocket) {
        let mut demux = Demuxer::new();
        let mut buf = vec![0u8; 65_536];
        let mut window = (0u64, 0u64); // (start utc_ms, bytes)
        loop {
            let n = match socket.recv(&mut buf).await {
                Ok(n) => n,
                Err(e) => {
                    // Windows reports ICMP "port unreachable" from earlier sends as an error.
                    tracing::debug!(error = %e, "video socket");
                    continue;
                }
            };
            self.datagram(&mut demux, &buf[..n], skywin_proto::time::utc_ms(), &mut window);
        }
    }

    fn datagram(&self, demux: &mut Demuxer, bytes: &[u8], now: u64, window: &mut (u64, u64)) {
        let units = demux.push(bytes);
        let mut rec_guard = self.recorder.lock().unwrap();
        if let Some(r) = rec_guard.as_mut() {
            if r.ts.write_all(bytes).is_err() {
                tracing::error!(path = %r.path.display(), "video recording write failed; recording stopped");
                *rec_guard = None;
                self.status.lock().unwrap().recording = None;
            } else {
                r.bytes += bytes.len() as u64;
            }
        }
        let mut st = self.status.lock().unwrap();
        st.last_packet_utc_ms = Some(now);
        if now.saturating_sub(window.0) >= 1000 {
            st.kbps = window.1 as f64 * 8.0 / now.saturating_sub(window.0).max(1) as f64;
            *window = (now, 0);
        }
        window.1 += bytes.len() as u64;
        st.codec = demux.video_codec();
        st.klv_stream = demux.has_klv();
        st.cc_errors = demux.stats.cc_errors;
        for u in units {
            match u {
                Unit::Video { codec, pts, data } => {
                    let key = codec == VideoCodec::H264 && h264_is_key(&data);
                    st.frames += 1;
                    st.key_frames += key as u64;
                    if pts.is_some() {
                        st.last_pts = pts;
                    }
                    if let (Some(r), Some(pts)) = (rec_guard.as_mut(), pts)
                        && now.saturating_sub(r.last_clock_utc_ms) >= 1000
                    {
                        r.last_clock_utc_ms = now;
                        let _ = writeln!(r.index, "{}", json!({"t": "clock", "pts": pts, "utc_ms": now}));
                    }
                    let _ = self.events.send(Event::Video { codec, pts, key, data: Arc::new(data) });
                }
                Unit::Klv { pts, data } => {
                    let mut i = 0;
                    while i < data.len() {
                        match klv::decode(&data[i..]) {
                            Ok((k, used)) => {
                                i += used;
                                st.klv_packets += 1;
                                if let Some(r) = rec_guard.as_mut() {
                                    let _ = writeln!(r.index, "{}", json!({"t": "klv", "pts": pts, "utc_ms": now, "klv": k}));
                                }
                                st.latest_klv = Some(k.clone());
                                st.latest_klv_utc_ms = Some(now);
                                let _ = self.events.send(Event::Klv { pts, klv: Box::new(k) });
                            }
                            Err(_) => {
                                st.klv_errors += 1;
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
}

/// True when an H.264 access unit holds an IDR slice or a sequence parameter set: a viewer
/// can start decoding here.
pub fn h264_is_key(annexb: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < annexb.len() {
        if annexb[i] == 0 && annexb[i + 1] == 0 && annexb[i + 2] == 1 {
            let t = annexb[i + 3] & 0x1f;
            if t == 5 || t == 7 {
                return true;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::h264_is_key;

    #[test]
    fn key_frames_are_found_by_nal_type() {
        assert!(h264_is_key(&[0, 0, 0, 1, 0x09, 0xf0, 0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x65, 9]));
        assert!(h264_is_key(&[0, 0, 1, 0x65, 1]));
        assert!(!h264_is_key(&[0, 0, 0, 1, 0x09, 0xf0, 0, 0, 0, 1, 0x41, 1, 2]));
        assert!(!h264_is_key(&[]));
    }
}
