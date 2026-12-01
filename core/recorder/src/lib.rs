//! Recording.
//!
//! * [`AuditLog`] (SE-02): append-only JSON Lines where every entry includes the hash of the
//!   previous one, so editing or deleting any entry breaks the chain and `verify` finds it.
//! * [`SessionRecorder`]: per-run folder with `telemetry.tlog` (standard Mission Planner tlog:
//!   8-byte big-endian UTC microseconds + raw MAVLink frame, readable by FlightLens) and
//!   `events.jsonl` (alerts, mode changes, commands).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    #[error("io error on {0}: {1}")]
    Io(PathBuf, std::io::Error),
    #[error("audit log {path} is broken at line {line}: {reason}")]
    Broken { path: PathBuf, line: usize, reason: String },
}

/// Who did something, recorded with every audit entry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Actor {
    pub username: String,
    pub roles: String,
    pub station: String,
}

impl Actor {
    pub fn system() -> Self {
        Self { username: "core".into(), roles: "system".into(), station: "core".into() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AuditEntry {
    pub seq: u64,
    pub t_utc_ms: u64,
    pub core_version: String,
    /// "command", "authority", "login", "login_failed", "logout", "alert_ack", ...
    pub kind: String,
    pub actor: Actor,
    pub aircraft: Option<u8>,
    /// Command, parameters, tier, result, reason.
    pub detail: serde_json::Value,
    pub prev_hash: String,
    #[serde(default)]
    pub hash: String,
}

impl AuditEntry {
    pub fn compute_hash(&self) -> String {
        let mut unhashed = self.clone();
        unhashed.hash = String::new();
        let body = serde_json::to_string(&unhashed).expect("serialisable");
        hex::encode(Sha256::digest(body.as_bytes()))
    }
}

pub struct AuditLog {
    path: PathBuf,
    file: File,
    last_hash: String,
    next_seq: u64,
}

impl AuditLog {
    /// Open (or create) the log. The existing chain is verified first; a broken log is not
    /// appended to, so evidence of tampering is never buried under new entries.
    pub fn open(path: &Path) -> Result<Self, RecordError> {
        let io = |e| RecordError::Io(path.into(), e);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let (last_hash, count) = if path.exists() { verify(path)? } else { (GENESIS.to_string(), 0) };
        let file = OpenOptions::new().create(true).append(true).open(path).map_err(io)?;
        Ok(Self { path: path.into(), file, last_hash, next_seq: count })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn append(
        &mut self,
        kind: &str,
        actor: &Actor,
        aircraft: Option<u8>,
        detail: serde_json::Value,
    ) -> Result<AuditEntry, RecordError> {
        let mut e = AuditEntry {
            seq: self.next_seq,
            t_utc_ms: skywin_proto::time::utc_ms(),
            core_version: skywin_proto::CORE_VERSION.into(),
            kind: kind.into(),
            actor: actor.clone(),
            aircraft,
            detail,
            prev_hash: self.last_hash.clone(),
            hash: String::new(),
        };
        e.hash = e.compute_hash();
        // One write per entry, so a reader never sees half a line.
        let mut line = serde_json::to_string(&e).expect("serialisable");
        line.push('\n');
        let io = |err| RecordError::Io(self.path.clone(), err);
        self.file.write_all(line.as_bytes()).map_err(io)?;
        self.file.sync_data().map_err(io)?;
        self.last_hash = e.hash.clone();
        self.next_seq += 1;
        Ok(e)
    }
}

/// Check that `e` is the entry that follows `prev_hash` at position `seq` and has not been
/// edited. The operations server uses this to extend a station's chain one entry at a time.
pub fn check_next(prev_hash: &str, seq: u64, e: &AuditEntry) -> Result<(), String> {
    if e.seq != seq {
        return Err(format!("sequence {} where {seq} was expected", e.seq));
    }
    if e.prev_hash != prev_hash {
        return Err(format!("entry {seq} does not follow the previous hash"));
    }
    if e.compute_hash() != e.hash {
        return Err(format!("entry {seq} hash mismatch (edited?)"));
    }
    Ok(())
}

/// Entries from position `from` on (at most `max`), as stored: for sync to the server.
pub fn read_from(path: &Path, from: u64, max: usize) -> Result<Vec<AuditEntry>, RecordError> {
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(RecordError::Io(path.into(), e)),
    };
    let mut out = Vec::new();
    for line in BufReader::new(f).lines() {
        let line = line.map_err(|e| RecordError::Io(path.into(), e))?;
        if line.trim().is_empty() {
            continue;
        }
        // A line the core is still writing does not parse yet: stop there, it comes next time.
        // (A damaged line also stops delivery; the server then reports the gap.)
        let Ok(e) = serde_json::from_str::<AuditEntry>(&line) else { break };
        if e.seq >= from {
            out.push(e);
            if out.len() >= max {
                break;
            }
        }
    }
    Ok(out)
}

/// Verify the whole chain. Returns the last hash and the number of entries.
pub fn verify(path: &Path) -> Result<(String, u64), RecordError> {
    let f = File::open(path).map_err(|e| RecordError::Io(path.into(), e))?;
    let mut prev = GENESIS.to_string();
    let mut n = 0u64;
    for (i, line) in BufReader::new(f).lines().enumerate() {
        let line = line.map_err(|e| RecordError::Io(path.into(), e))?;
        if line.trim().is_empty() {
            continue;
        }
        let broken = |reason: String| RecordError::Broken { path: path.into(), line: i + 1, reason };
        let e: AuditEntry = serde_json::from_str(&line).map_err(|err| broken(format!("not an audit entry: {err}")))?;
        if e.seq != n {
            return Err(broken(format!("sequence {} where {} was expected (entry removed?)", e.seq, n)));
        }
        if e.prev_hash != prev {
            return Err(broken("previous-hash mismatch (entry removed or reordered?)".into()));
        }
        if e.compute_hash() != e.hash {
            return Err(broken("hash mismatch (entry edited?)".into()));
        }
        prev = e.hash;
        n += 1;
    }
    Ok((prev, n))
}

/// A per-flight tlog: the frames of one aircraft while its mission record is open.
struct Tap {
    system_id: u8,
    path: PathBuf,
    out: BufWriter<File>,
    hash: Sha256,
    size: u64,
}

/// A finished flight log, ready to queue for FlightLens.
#[derive(Debug, Clone)]
pub struct FlightLog {
    pub path: PathBuf,
    pub sha256: String,
    pub size: u64,
}

/// Records one run of the core: raw telemetry and events, plus one tlog per open record.
pub struct SessionRecorder {
    pub dir: PathBuf,
    tlog: BufWriter<File>,
    events: BufWriter<File>,
    frames: u64,
    taps: std::collections::HashMap<String, Tap>,
}

impl SessionRecorder {
    pub fn start(root: &Path) -> Result<Self, RecordError> {
        let stamp = utc_stamp(skywin_proto::time::utc_ms());
        let dir = root.join(stamp);
        let io = |p: &Path| {
            let p = p.to_path_buf();
            move |e| RecordError::Io(p, e)
        };
        std::fs::create_dir_all(&dir).map_err(io(&dir))?;
        let tlog = File::create(dir.join("telemetry.tlog")).map_err(io(&dir))?;
        let events = File::create(dir.join("events.jsonl")).map_err(io(&dir))?;
        let mut r = Self { dir, tlog: BufWriter::new(tlog), events: BufWriter::new(events), frames: 0, taps: Default::default() };
        r.event("session_start", serde_json::json!({ "core_version": skywin_proto::CORE_VERSION }));
        Ok(r)
    }

    pub fn frame(&mut self, utc_us: u64, system_id: u8, raw: &[u8]) {
        let stamp = utc_us.to_be_bytes();
        let _ = self.tlog.write_all(&stamp);
        let _ = self.tlog.write_all(raw);
        self.frames += 1;
        for t in self.taps.values_mut().filter(|t| t.system_id == system_id) {
            for chunk in [&stamp[..], raw] {
                if t.out.write_all(chunk).is_ok() {
                    t.hash.update(chunk);
                    t.size += chunk.len() as u64;
                }
            }
        }
    }

    /// Start a flight log for one record (frames from `system_id` only).
    pub fn start_flight_log(&mut self, record: &str, system_id: u8, path: &Path) -> Result<(), RecordError> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| RecordError::Io(dir.into(), e))?;
        }
        let f = File::create(path).map_err(|e| RecordError::Io(path.into(), e))?;
        self.taps.insert(
            record.to_string(),
            Tap { system_id, path: path.into(), out: BufWriter::new(f), hash: Sha256::new(), size: 0 },
        );
        Ok(())
    }

    /// Finish a record's flight log; `None` if none was started.
    pub fn finish_flight_log(&mut self, record: &str) -> Option<FlightLog> {
        let mut t = self.taps.remove(record)?;
        let _ = t.out.flush();
        Some(FlightLog { path: t.path, sha256: hex::encode(t.hash.finalize()), size: t.size })
    }

    pub fn event(&mut self, kind: &str, data: serde_json::Value) {
        let line = serde_json::json!({ "t_utc_ms": skywin_proto::time::utc_ms(), "kind": kind, "data": data });
        let _ = writeln!(self.events, "{line}");
    }

    pub fn flush(&mut self) {
        let _ = self.tlog.flush();
        let _ = self.events.flush();
        for t in self.taps.values_mut() {
            let _ = t.out.flush();
        }
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }
}

impl Drop for SessionRecorder {
    fn drop(&mut self) {
        self.event("session_end", serde_json::json!({ "frames": self.frames }));
        self.flush();
    }
}

/// `20261126T101500Z` from UTC milliseconds (no external date crate).
pub fn utc_stamp(ms: u64) -> String {
    let secs = ms / 1000;
    let (h, m, s) = ((secs / 3600) % 24, (secs / 60) % 60, secs % 60);
    // Civil-from-days (Howard Hinnant).
    let z = (secs / 86400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(mo <= 2);
    format!("{y:04}{mo:02}{d:02}T{h:02}{m:02}{s:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let mut b = [0u8; 8];
        for (i, x) in b.iter_mut().enumerate() {
            *x = (std::process::id() as u8).wrapping_add(i as u8 * 31);
        }
        std::env::temp_dir().join(format!(
            "skywin-rec-{name}-{}-{}",
            hex::encode(b),
            skywin_proto::time::utc_us()
        ))
    }

    fn actor() -> Actor {
        Actor { username: "pilot1".into(), roles: "pilot".into(), station: "pilot-1".into() }
    }

    #[test]
    fn chain_verifies_and_survives_reopen() {
        let p = tmp("ok").join("audit.jsonl");
        {
            let mut log = AuditLog::open(&p).unwrap();
            log.append("command", &actor(), Some(1), serde_json::json!({"command": "arm", "tier": 2})).unwrap();
            log.append("command", &actor(), Some(1), serde_json::json!({"command": "takeoff", "alt": 20.5})).unwrap();
        }
        let mut log = AuditLog::open(&p).unwrap();
        let e = log.append("logout", &actor(), None, serde_json::json!({})).unwrap();
        assert_eq!(e.seq, 2);
        assert_eq!(verify(&p).unwrap().1, 3);
    }

    #[test]
    fn edits_deletions_and_reorders_are_detected() {
        let p = tmp("tamper").join("audit.jsonl");
        {
            let mut log = AuditLog::open(&p).unwrap();
            for c in ["arm", "takeoff", "land"] {
                log.append("command", &actor(), Some(1), serde_json::json!({ "command": c })).unwrap();
            }
        }
        let original = std::fs::read_to_string(&p).unwrap();
        let lines: Vec<&str> = original.lines().collect();

        std::fs::write(&p, original.replace("takeoff", "hold")).unwrap();
        assert!(matches!(verify(&p), Err(RecordError::Broken { line: 2, .. })));

        std::fs::write(&p, format!("{}\n{}\n", lines[0], lines[2])).unwrap();
        assert!(matches!(verify(&p), Err(RecordError::Broken { line: 2, .. })));

        std::fs::write(&p, format!("{}\n{}\n{}\n", lines[1], lines[0], lines[2])).unwrap();
        assert!(verify(&p).is_err());

        // A broken log is never appended to.
        assert!(AuditLog::open(&p).is_err());
    }

    #[test]
    fn tlog_layout_is_timestamp_then_frame() {
        let root = tmp("session");
        let dir;
        {
            let mut r = SessionRecorder::start(&root).unwrap();
            dir = r.dir.clone();
            r.frame(0x0102030405060708, 1, &[0xFD, 1, 2]);
        }
        let bytes = std::fs::read(dir.join("telemetry.tlog")).unwrap();
        assert_eq!(bytes, vec![1, 2, 3, 4, 5, 6, 7, 8, 0xFD, 1, 2]);
        let events = std::fs::read_to_string(dir.join("events.jsonl")).unwrap();
        assert!(events.contains("session_start") && events.contains("session_end"));
    }

    #[test]
    fn flight_log_keeps_one_aircraft_and_its_hash() {
        let root = tmp("tap");
        let mut r = SessionRecorder::start(&root).unwrap();
        let p = root.join("records").join("R1.tlog");
        r.frame(1, 1, &[0xFD, 0]);
        r.start_flight_log("R1", 1, &p).unwrap();
        r.frame(2, 1, &[0xFD, 1]);
        r.frame(3, 2, &[0xFD, 2]); // another aircraft
        r.frame(4, 1, &[0xFD, 3]);
        let log = r.finish_flight_log("R1").unwrap();
        r.frame(5, 1, &[0xFD, 4]); // after closing
        let bytes = std::fs::read(&p).unwrap();
        assert_eq!(bytes.len(), 20);
        assert_eq!(log.size, 20);
        assert_eq!(log.sha256, hex::encode(Sha256::digest(&bytes)));
        assert_eq!(&bytes[8..10], &[0xFD, 1]);
        assert_eq!(&bytes[18..20], &[0xFD, 3]);
        assert!(r.finish_flight_log("R1").is_none());
    }

    #[test]
    fn utc_stamp_formats() {
        assert_eq!(utc_stamp(0), "19700101T000000Z");
        assert_eq!(utc_stamp(1_795_682_096_000), "20261126T083456Z");
    }
}
