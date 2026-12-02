//! Mission records (DP-01), stored in SQLite on the field station.
//!
//! One record per procedure run: aircraft, mission plan, procedure results with overrides,
//! crew, take-off and landing times, commands, alerts, outcome, software version and the
//! session tlog for FlightLens. Records are append-mostly; a closed record is never changed.

use rusqlite::{params, Connection, OptionalExtension};
pub mod fleet;

use skywin_proto::api::{
    LogSync, MissionOutcome, MissionPlan, RecordEvent, RecordListItem, RecordSummary, StepState, StepStatus, SyncState,
};
use std::path::Path;

pub type Result<T> = std::result::Result<T, String>;

const SCHEMA_VERSION: i64 = 3;

fn err(e: rusqlite::Error) -> String {
    format!("record store: {e}")
}

pub struct NewRecord<'a> {
    pub id: &'a str,
    pub aircraft: u8,
    pub aircraft_name: &'a str,
    pub station: &'a str,
    pub procedure_id: &'a str,
    pub procedure_name: &'a str,
    pub procedure_version: u32,
    pub mission: Option<&'a MissionPlan>,
    pub tlog: Option<String>,
    pub started_utc_ms: u64,
}

pub struct Records {
    conn: Connection,
}

/// A closed record's outstanding deliveries to the operations server.
#[derive(Debug, Clone, PartialEq)]
pub struct OpsJob {
    pub record_id: String,
    /// The record itself has not reached the server.
    pub body: bool,
    /// A FlightLens analysis the server has not seen (its change key).
    pub analysis: Option<String>,
    /// The flight log has not reached the server.
    pub log: Option<OpsLog>,
    pub attempts: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OpsLog {
    pub path: String,
    pub sha256: String,
    pub size_bytes: u64,
}

fn outcome_str(o: MissionOutcome) -> &'static str {
    match o {
        MissionOutcome::Completed => "completed",
        MissionOutcome::Partial => "partial",
        MissionOutcome::Aborted => "aborted",
    }
}

fn outcome_parse(s: Option<String>) -> Option<MissionOutcome> {
    match s.as_deref() {
        Some("completed") => Some(MissionOutcome::Completed),
        Some("partial") => Some(MissionOutcome::Partial),
        Some("aborted") => Some(MissionOutcome::Aborted),
        _ => None,
    }
}

impl Records {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        }
        Self::init(Connection::open(path).map_err(err)?)
    }

    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory().map_err(err)?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;").map_err(err)?;
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(err)?;
        if v > SCHEMA_VERSION {
            return Err(format!("record store is schema {v}, newer than this core ({SCHEMA_VERSION}); refusing to touch it"));
        }
        if v < 1 {
            conn.execute_batch(
                "CREATE TABLE records (
                    id TEXT PRIMARY KEY,
                    aircraft INTEGER NOT NULL,
                    aircraft_name TEXT NOT NULL,
                    station TEXT NOT NULL,
                    core_version TEXT NOT NULL,
                    procedure_id TEXT NOT NULL,
                    procedure_name TEXT NOT NULL,
                    procedure_version INTEGER NOT NULL,
                    mission_json TEXT,
                    tlog TEXT,
                    started_utc_ms INTEGER NOT NULL,
                    takeoff_utc_ms INTEGER,
                    landing_utc_ms INTEGER,
                    closed_utc_ms INTEGER,
                    outcome TEXT,
                    outcome_reason TEXT,
                    closed_by TEXT
                 );
                 CREATE TABLE steps (
                    record_id TEXT NOT NULL REFERENCES records(id),
                    ord INTEGER NOT NULL,
                    step_id TEXT NOT NULL,
                    state_json TEXT NOT NULL,
                    PRIMARY KEY (record_id, step_id)
                 );
                 CREATE TABLE events (
                    record_id TEXT NOT NULL REFERENCES records(id),
                    t_utc_ms INTEGER NOT NULL,
                    kind TEXT NOT NULL,
                    text TEXT NOT NULL
                 );
                 CREATE INDEX events_record ON events(record_id, t_utc_ms);
                 CREATE TABLE crew (
                    record_id TEXT NOT NULL REFERENCES records(id),
                    who TEXT NOT NULL,
                    PRIMARY KEY (record_id, who)
                 );
                 PRAGMA user_version = 1;",
            )
            .map_err(err)?;
        }
        if v < 2 {
            // Phase 3: FlightLens sync queue (DP-02), batteries, maintenance (DP-03/04).
            conn.execute_batch(
                "CREATE TABLE sync (
                    record_id TEXT PRIMARY KEY REFERENCES records(id),
                    path TEXT NOT NULL,
                    sha256 TEXT NOT NULL,
                    size_bytes INTEGER NOT NULL,
                    state TEXT NOT NULL,
                    attempts INTEGER NOT NULL DEFAULT 0,
                    next_try_utc_ms INTEGER NOT NULL DEFAULT 0,
                    last_error TEXT,
                    flightlens_id TEXT,
                    verdict TEXT,
                    score INTEGER,
                    problems INTEGER,
                    attentions INTEGER,
                    report_url TEXT,
                    updated_utc_ms INTEGER
                 );
                 CREATE TABLE record_batteries (
                    record_id TEXT NOT NULL REFERENCES records(id),
                    battery TEXT NOT NULL,
                    PRIMARY KEY (record_id, battery)
                 );
                 CREATE TABLE maintenance_done (
                    aircraft TEXT NOT NULL,
                    item TEXT NOT NULL,
                    t_utc_ms INTEGER NOT NULL,
                    by_who TEXT NOT NULL,
                    note TEXT
                 );
                 CREATE TABLE fleet_status (
                    aircraft TEXT PRIMARY KEY,
                    in_maintenance INTEGER NOT NULL,
                    note TEXT,
                    by_who TEXT NOT NULL,
                    t_utc_ms INTEGER NOT NULL
                 );
                 PRAGMA user_version = 2;",
            )
            .map_err(err)?;
        }
        if v < 3 {
            // Phase 4: what each closed record has delivered to the operations server.
            conn.execute_batch(
                "CREATE TABLE ops_sync (
                    record_id TEXT PRIMARY KEY REFERENCES records(id),
                    body_sent INTEGER NOT NULL DEFAULT 0,
                    analysis_sent TEXT,
                    log_sent INTEGER NOT NULL DEFAULT 0,
                    attempts INTEGER NOT NULL DEFAULT 0,
                    next_try_utc_ms INTEGER NOT NULL DEFAULT 0,
                    last_error TEXT,
                    updated_utc_ms INTEGER NOT NULL DEFAULT 0
                 );
                 PRAGMA user_version = 3;",
            )
            .map_err(err)?;
        }
        Ok(Self { conn })
    }

    fn is_closed(&self, id: &str) -> Result<bool> {
        let c: Option<Option<i64>> = self
            .conn
            .query_row("SELECT closed_utc_ms FROM records WHERE id = ?1", [id], |r| r.get(0))
            .optional()
            .map_err(err)?;
        match c {
            None => Err(format!("no record {id}")),
            Some(c) => Ok(c.is_some()),
        }
    }

    pub fn create(&self, r: &NewRecord, steps: &[StepState]) -> Result<()> {
        let mission = r.mission.map(|m| serde_json::to_string(m).expect("serialisable"));
        self.conn
            .execute(
                "INSERT INTO records (id, aircraft, aircraft_name, station, core_version, procedure_id, procedure_name,
                                      procedure_version, mission_json, tlog, started_utc_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    r.id,
                    r.aircraft,
                    r.aircraft_name,
                    r.station,
                    skywin_proto::CORE_VERSION,
                    r.procedure_id,
                    r.procedure_name,
                    r.procedure_version,
                    mission,
                    r.tlog,
                    r.started_utc_ms as i64
                ],
            )
            .map_err(err)?;
        for (i, s) in steps.iter().enumerate() {
            self.conn
                .execute(
                    "INSERT INTO steps (record_id, ord, step_id, state_json) VALUES (?1, ?2, ?3, ?4)",
                    params![r.id, i as i64, s.id, serde_json::to_string(s).expect("serialisable")],
                )
                .map_err(err)?;
        }
        Ok(())
    }

    pub fn save_step(&self, record: &str, s: &StepState) -> Result<()> {
        if self.is_closed(record)? {
            return Err("this record is closed".into());
        }
        self.conn
            .execute(
                "UPDATE steps SET state_json = ?3 WHERE record_id = ?1 AND step_id = ?2",
                params![record, s.id, serde_json::to_string(s).expect("serialisable")],
            )
            .map_err(err)?;
        if let Some(by) = s.by.as_deref().filter(|b| !b.starts_with("core")) {
            self.add_crew(record, by)?;
        }
        Ok(())
    }

    pub fn add_crew(&self, record: &str, who: &str) -> Result<()> {
        self.conn
            .execute("INSERT OR IGNORE INTO crew (record_id, who) VALUES (?1, ?2)", params![record, who])
            .map(|_| ())
            .map_err(err)
    }

    pub fn event(&self, record: &str, t_utc_ms: u64, kind: &str, text: &str) -> Result<()> {
        if self.is_closed(record)? {
            return Ok(()); // events after closing (e.g. late alerts) are not part of the record
        }
        self.conn
            .execute(
                "INSERT INTO events (record_id, t_utc_ms, kind, text) VALUES (?1, ?2, ?3, ?4)",
                params![record, t_utc_ms as i64, kind, text],
            )
            .map(|_| ())
            .map_err(err)
    }

    /// First take-off is kept; the landing time is the latest landing.
    pub fn set_takeoff(&self, record: &str, t: u64) -> Result<()> {
        self.conn
            .execute(
                "UPDATE records SET takeoff_utc_ms = COALESCE(takeoff_utc_ms, ?2) WHERE id = ?1 AND closed_utc_ms IS NULL",
                params![record, t as i64],
            )
            .map(|_| ())
            .map_err(err)
    }

    pub fn set_landing(&self, record: &str, t: u64) -> Result<()> {
        self.conn
            .execute(
                "UPDATE records SET landing_utc_ms = ?2 WHERE id = ?1 AND closed_utc_ms IS NULL AND takeoff_utc_ms IS NOT NULL",
                params![record, t as i64],
            )
            .map(|_| ())
            .map_err(err)
    }

    pub fn close(&self, record: &str, outcome: MissionOutcome, reason: Option<&str>, by: &str, t: u64) -> Result<()> {
        if self.is_closed(record)? {
            return Err("this record is already closed".into());
        }
        self.add_crew(record, by)?;
        self.conn
            .execute(
                "UPDATE records SET closed_utc_ms = ?2, outcome = ?3, outcome_reason = ?4, closed_by = ?5 WHERE id = ?1",
                params![record, t as i64, outcome_str(outcome), reason, by],
            )
            .map(|_| ())
            .map_err(err)
    }

    pub fn list(&self) -> Result<Vec<RecordListItem>> {
        let mut st = self
            .conn
            .prepare(
                "SELECT r.id, r.aircraft, r.aircraft_name, r.mission_json, r.started_utc_ms, r.closed_utc_ms, r.outcome,
                        (SELECT COUNT(*) FROM steps s WHERE s.record_id = r.id AND s.state_json LIKE '%\"status\":\"overridden\"%'),
                        y.verdict, y.state
                 FROM records r LEFT JOIN sync y ON y.record_id = r.id ORDER BY r.started_utc_ms DESC",
            )
            .map_err(err)?;
        let rows = st
            .query_map([], |r| {
                let mission: Option<String> = r.get(3)?;
                Ok(RecordListItem {
                    id: r.get(0)?,
                    aircraft: r.get(1)?,
                    aircraft_name: r.get(2)?,
                    mission_name: mission
                        .and_then(|m| serde_json::from_str::<MissionPlan>(&m).ok())
                        .map(|m| m.template_name),
                    started_utc_ms: r.get::<_, i64>(4)? as u64,
                    closed_utc_ms: r.get::<_, Option<i64>>(5)?.map(|x| x as u64),
                    outcome: outcome_parse(r.get(6)?),
                    overrides: r.get::<_, i64>(7)? as u32,
                    verdict: r.get(8)?,
                    sync: r.get::<_, Option<String>>(9)?.map(|s| sync_state(&s)),
                })
            })
            .map_err(err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(err)
    }

    pub fn summary(&self, id: &str) -> Result<RecordSummary> {
        let mut s = self
            .conn
            .query_row(
                "SELECT id, aircraft, aircraft_name, core_version, station, mission_json, procedure_id, procedure_name,
                        procedure_version, started_utc_ms, takeoff_utc_ms, landing_utc_ms, closed_utc_ms, outcome,
                        outcome_reason, closed_by, tlog
                 FROM records WHERE id = ?1",
                [id],
                |r| {
                    let mission: Option<String> = r.get(5)?;
                    let takeoff = r.get::<_, Option<i64>>(10)?.map(|x| x as u64);
                    let landing = r.get::<_, Option<i64>>(11)?.map(|x| x as u64);
                    Ok(RecordSummary {
                        id: r.get(0)?,
                        aircraft: r.get(1)?,
                        aircraft_name: r.get(2)?,
                        core_version: r.get(3)?,
                        station: r.get(4)?,
                        mission: mission.and_then(|m| serde_json::from_str(&m).ok()),
                        procedure_id: r.get(6)?,
                        procedure_name: r.get(7)?,
                        procedure_version: r.get(8)?,
                        crew: vec![],
                        started_utc_ms: r.get::<_, i64>(9)? as u64,
                        takeoff_utc_ms: takeoff,
                        landing_utc_ms: landing,
                        closed_utc_ms: r.get::<_, Option<i64>>(12)?.map(|x| x as u64),
                        flight_duration_s: match (takeoff, landing) {
                            (Some(a), Some(b)) if b > a => Some((b - a) as f32 / 1000.0),
                            _ => None,
                        },
                        outcome: outcome_parse(r.get(13)?),
                        outcome_reason: r.get(14)?,
                        closed_by: r.get(15)?,
                        steps: vec![],
                        overrides: vec![],
                        commands: vec![],
                        alerts: vec![],
                        tlog: r.get(16)?,
                        log: None,
                        batteries: vec![],
                    })
                },
            )
            .optional()
            .map_err(err)?
            .ok_or_else(|| format!("no record {id}"))?;

        let mut st = self.conn.prepare("SELECT state_json FROM steps WHERE record_id = ?1 ORDER BY ord").map_err(err)?;
        s.steps = st
            .query_map([id], |r| r.get::<_, String>(0))
            .map_err(err)?
            .filter_map(|j| j.ok().and_then(|j| serde_json::from_str::<StepState>(&j).ok()))
            .collect();
        s.overrides = s.steps.iter().filter(|x| x.status == StepStatus::Overridden).cloned().collect();

        let mut st = self.conn.prepare("SELECT who FROM crew WHERE record_id = ?1 ORDER BY who").map_err(err)?;
        s.crew = st.query_map([id], |r| r.get(0)).map_err(err)?.filter_map(|x| x.ok()).collect();

        let mut st = self
            .conn
            .prepare("SELECT t_utc_ms, kind, text FROM events WHERE record_id = ?1 ORDER BY t_utc_ms, rowid")
            .map_err(err)?;
        let events: Vec<(String, RecordEvent)> = st
            .query_map([id], |r| {
                let kind: String = r.get(1)?;
                Ok((kind.clone(), RecordEvent { t_utc_ms: r.get::<_, i64>(0)? as u64, kind, text: r.get(2)? }))
            })
            .map_err(err)?
            .filter_map(|x| x.ok())
            .collect();
        s.log = self.log_sync(id)?;
        s.batteries = self.batteries(id)?;
        for (k, e) in events {
            if k == "alert" {
                s.alerts.push(e);
            } else {
                s.commands.push(e);
            }
        }
        Ok(s)
    }
}

fn sync_state(s: &str) -> SyncState {
    match s {
        "analysing" => SyncState::Analysing,
        "done" => SyncState::Done,
        "failed" => SyncState::Failed,
        _ => SyncState::Queued,
    }
}

/// A queued or in-progress upload, as the sync worker sees it.
#[derive(Debug, Clone)]
pub struct SyncJob {
    pub record_id: String,
    pub aircraft_name: String,
    pub path: String,
    pub sha256: String,
    pub state: SyncState,
    pub attempts: u32,
    pub flightlens_id: Option<String>,
}

impl Records {
    // ---- FlightLens sync queue (DP-02) ------------------------------------------------------

    /// Queue a flight log for FlightLens. Kept across restarts until FlightLens has it.
    pub fn enqueue_log(&self, record: &str, path: &str, sha256: &str, size: u64) -> Result<()> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO sync (record_id, path, sha256, size_bytes, state, attempts, next_try_utc_ms, updated_utc_ms)
                 VALUES (?1, ?2, ?3, ?4, 'queued', 0, 0, ?5)",
                params![record, path, sha256, size as i64, skywin_proto::time::utc_ms() as i64],
            )
            .map(|_| ())
            .map_err(err)
    }

    /// Jobs to work on now: queued ones whose retry time has come, and every analysing one.
    pub fn due_sync(&self, now: u64) -> Result<Vec<SyncJob>> {
        let mut st = self
            .conn
            .prepare(
                "SELECT y.record_id, r.aircraft_name, y.path, y.sha256, y.state, y.attempts, y.flightlens_id
                 FROM sync y JOIN records r ON r.id = y.record_id
                 WHERE (y.state = 'queued' AND y.next_try_utc_ms <= ?1) OR y.state = 'analysing'
                 ORDER BY y.updated_utc_ms",
            )
            .map_err(err)?;
        let rows = st
            .query_map([now as i64], |r| {
                Ok(SyncJob {
                    record_id: r.get(0)?,
                    aircraft_name: r.get(1)?,
                    path: r.get(2)?,
                    sha256: r.get(3)?,
                    state: sync_state(&r.get::<_, String>(4)?),
                    attempts: r.get::<_, i64>(5)? as u32,
                    flightlens_id: r.get(6)?,
                })
            })
            .map_err(err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(err)
    }

    fn set_sync(&self, record: &str, sql: &str, extra: &[&dyn rusqlite::ToSql]) -> Result<()> {
        let mut all: Vec<&dyn rusqlite::ToSql> = vec![&record];
        all.extend_from_slice(extra);
        let now = skywin_proto::time::utc_ms() as i64;
        all.push(&now);
        let n = all.len();
        let sql = format!("UPDATE sync SET {sql}, updated_utc_ms = ?{n} WHERE record_id = ?1");
        self.conn.execute(&sql, rusqlite::params_from_iter(all)).map(|_| ()).map_err(err)
    }

    pub fn sync_uploaded(&self, record: &str, flightlens_id: &str) -> Result<()> {
        self.set_sync(record, "state = 'analysing', flightlens_id = ?2, last_error = NULL", &[&flightlens_id])
    }

    /// A temporary failure: try again at `next_try`.
    pub fn sync_retry(&self, record: &str, error: &str, next_try: u64) -> Result<()> {
        self.set_sync(record, "attempts = attempts + 1, last_error = ?2, next_try_utc_ms = ?3", &[&error, &(next_try as i64)])
    }

    pub fn sync_failed(&self, record: &str, error: &str) -> Result<()> {
        self.set_sync(record, "state = 'failed', last_error = ?2", &[&error])
    }

    pub fn sync_done(
        &self,
        record: &str,
        verdict: Option<&str>,
        score: Option<i64>,
        problems: Option<i64>,
        attentions: Option<i64>,
        report_url: &str,
    ) -> Result<()> {
        self.set_sync(
            record,
            "state = 'done', last_error = NULL, verdict = ?2, score = ?3, problems = ?4, attentions = ?5, report_url = ?6",
            &[&verdict, &score, &problems, &attentions, &report_url],
        )
    }

    pub fn log_sync(&self, record: &str) -> Result<Option<LogSync>> {
        self.conn
            .query_row(
                "SELECT state, path, sha256, size_bytes, attempts, last_error, flightlens_id, verdict, score, problems, attentions, report_url
                 FROM sync WHERE record_id = ?1",
                [record],
                |r| {
                    Ok(LogSync {
                        state: sync_state(&r.get::<_, String>(0)?),
                        path: r.get(1)?,
                        sha256: r.get(2)?,
                        size_bytes: r.get::<_, i64>(3)? as u64,
                        attempts: r.get::<_, i64>(4)? as u32,
                        last_error: r.get(5)?,
                        flightlens_id: r.get(6)?,
                        verdict: r.get(7)?,
                        score: r.get(8)?,
                        problems: r.get(9)?,
                        attentions: r.get(10)?,
                        report_url: r.get(11)?,
                    })
                },
            )
            .optional()
            .map_err(err)
    }

    // ---- Operations server sync (phase 4) ----------------------------------------------------

    /// Closed records with something the operations server does not have yet, whose retry
    /// time has come: the record itself, a newer FlightLens analysis, or the flight log.
    pub fn ops_due(&self, now: u64) -> Result<Vec<OpsJob>> {
        let mut st = self
            .conn
            .prepare(
                "SELECT r.id, COALESCE(o.body_sent, 0), o.analysis_sent, COALESCE(o.log_sent, 0), COALESCE(o.attempts, 0),
                        y.state || '|' || COALESCE(y.verdict, '') || '|' || COALESCE(y.score, '') || '|' || COALESCE(y.problems, '')
                            || '|' || COALESCE(y.attentions, '') || '|' || COALESCE(y.report_url, ''),
                        y.path, y.sha256, y.size_bytes
                 FROM records r
                 LEFT JOIN ops_sync o ON o.record_id = r.id
                 LEFT JOIN sync y ON y.record_id = r.id
                 WHERE r.closed_utc_ms IS NOT NULL AND COALESCE(o.next_try_utc_ms, 0) <= ?1
                 ORDER BY r.closed_utc_ms",
            )
            .map_err(err)?;
        let rows = st
            .query_map([now as i64], |r| {
                let body_sent: i64 = r.get(1)?;
                let analysis_sent: Option<String> = r.get(2)?;
                let log_sent: i64 = r.get(3)?;
                let analysis_now: Option<String> = r.get(5)?;
                let path: Option<String> = r.get(6)?;
                let sha: Option<String> = r.get(7)?;
                let size: Option<i64> = r.get(8)?;
                Ok(OpsJob {
                    record_id: r.get(0)?,
                    body: body_sent == 0,
                    analysis: analysis_now.filter(|k| Some(k) != analysis_sent.as_ref()),
                    log: match (log_sent, path, sha, size) {
                        (0, Some(p), Some(s), Some(n)) => Some(OpsLog { path: p, sha256: s, size_bytes: n as u64 }),
                        _ => None,
                    },
                    attempts: r.get::<_, i64>(4)? as u32,
                })
            })
            .map_err(err)?;
        let all = rows.collect::<std::result::Result<Vec<_>, _>>().map_err(err)?;
        Ok(all.into_iter().filter(|j| j.body || j.analysis.is_some() || j.log.is_some()).collect())
    }

    fn ops_upsert(&self, record: &str, set: &str, extra: &[&dyn rusqlite::ToSql]) -> Result<()> {
        let now = skywin_proto::time::utc_ms() as i64;
        self.conn
            .execute("INSERT OR IGNORE INTO ops_sync (record_id, updated_utc_ms) VALUES (?1, ?2)", params![record, now])
            .map_err(err)?;
        let mut all: Vec<&dyn rusqlite::ToSql> = vec![&record, &now];
        all.extend_from_slice(extra);
        let sql = format!("UPDATE ops_sync SET {set}, updated_utc_ms = ?2 WHERE record_id = ?1");
        self.conn.execute(&sql, rusqlite::params_from_iter(all)).map(|_| ()).map_err(err)
    }

    /// The server has the record body.
    pub fn ops_body_sent(&self, record: &str) -> Result<()> {
        self.ops_upsert(record, "body_sent = 1, attempts = 0, next_try_utc_ms = 0, last_error = NULL", &[])
    }

    /// The server has this version of the FlightLens analysis.
    pub fn ops_analysis_sent(&self, record: &str, key: &str) -> Result<()> {
        self.ops_upsert(record, "analysis_sent = ?3, attempts = 0, next_try_utc_ms = 0, last_error = NULL", &[&key])
    }

    /// The server has the flight log (hash checked on arrival).
    pub fn ops_log_sent(&self, record: &str) -> Result<()> {
        self.ops_upsert(record, "log_sent = 1, attempts = 0, next_try_utc_ms = 0, last_error = NULL", &[])
    }

    /// Something failed: try this record again at `next_try`.
    pub fn ops_retry(&self, record: &str, error: &str, next_try: u64) -> Result<()> {
        self.ops_upsert(record, "attempts = attempts + 1, last_error = ?3, next_try_utc_ms = ?4", &[&error, &(next_try as i64)])
    }

    /// Closed records the server does not fully have yet (whatever their retry time).
    /// Records whose flight log the operations server holds but which have no FlightLens
    /// verdict here yet (no FlightLens reachable from this station): the server may have one.
    pub fn awaiting_server_verdict(&self) -> Result<Vec<String>> {
        let mut st = self
            .conn
            .prepare(
                "SELECT y.record_id FROM sync y JOIN ops_sync o ON o.record_id = y.record_id
                 WHERE y.state = 'queued' AND o.log_sent = 1 ORDER BY y.updated_utc_ms LIMIT 100",
            )
            .map_err(err)?;
        let rows = st.query_map([], |r| r.get(0)).map_err(err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(err)
    }

    pub fn ops_pending(&self) -> Result<u32> {
        Ok(self.ops_due(u64::MAX / 2)?.len() as u32)
    }

    // ---- Batteries and maintenance (DP-03, DP-04) -------------------------------------------

    pub fn add_battery(&self, record: &str, battery: &str) -> Result<()> {
        self.conn
            .execute("INSERT OR IGNORE INTO record_batteries (record_id, battery) VALUES (?1, ?2)", params![record, battery])
            .map(|_| ())
            .map_err(err)
    }

    pub fn batteries(&self, record: &str) -> Result<Vec<String>> {
        let mut st = self.conn.prepare("SELECT battery FROM record_batteries WHERE record_id = ?1 ORDER BY battery").map_err(err)?;
        let rows = st.query_map([record], |r| r.get(0)).map_err(err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(err)
    }

    pub fn maintenance_done(&self, aircraft: &str, item: &str, by: &str, note: Option<&str>, t: u64) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO maintenance_done (aircraft, item, t_utc_ms, by_who, note) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![aircraft, item, t as i64, by, note],
            )
            .map(|_| ())
            .map_err(err)
    }

    pub fn set_in_maintenance(&self, aircraft: &str, on: bool, note: Option<&str>, by: &str, t: u64) -> Result<()> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO fleet_status (aircraft, in_maintenance, note, by_who, t_utc_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![aircraft, on, note, by, t as i64],
            )
            .map(|_| ())
            .map_err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skywin_proto::api::{Role, StepKind};

    fn step(id: &str, status: StepStatus) -> StepState {
        StepState {
            id: id.into(),
            phase: "preflight".into(),
            kind: StepKind::Manual,
            text: id.into(),
            role: Role::Pilot,
            status,
            live: None,
            detail: None,
            value: None,
            unit: None,
            min: None,
            max: None,
            by: None,
            at_utc_ms: None,
            override_reason: None,
        }
    }

    fn new(r: &Records) {
        r.create(
            &NewRecord {
                id: "R1",
                aircraft: 1,
                aircraft_name: "SW-01",
                station: "field-1",
                procedure_id: "standard",
                procedure_name: "Standard flight",
                procedure_version: 1,
                mission: None,
                tlog: Some("data/sessions/x/telemetry.tlog".into()),
                started_utc_ms: 1000,
            },
            &[step("props", StepStatus::Pending), step("wind", StepStatus::Pending)],
        )
        .unwrap();
    }

    #[test]
    fn a_full_record() {
        let r = Records::in_memory().unwrap();
        new(&r);
        let mut s = step("props", StepStatus::Passed);
        s.by = Some("p1 (pilot) at pilot-1".into());
        r.save_step("R1", &s).unwrap();
        let mut o = step("wind", StepStatus::Overridden);
        o.by = Some("c1 (commander) at cmd-1".into());
        o.override_reason = Some("gusts only".into());
        r.save_step("R1", &o).unwrap();
        r.event("R1", 2000, "command", "p1 at pilot-1: arm (accepted)").unwrap();
        r.event("R1", 2500, "alert", "Battery low 28%").unwrap();
        r.set_takeoff("R1", 3000).unwrap();
        r.set_takeoff("R1", 9999).unwrap(); // first take-off is kept
        r.set_landing("R1", 63_000).unwrap();
        r.close("R1", MissionOutcome::Completed, None, "c1 (commander) at cmd-1", 70_000).unwrap();

        let sum = r.summary("R1").unwrap();
        assert_eq!(sum.flight_duration_s, Some(60.0));
        assert_eq!(sum.outcome, Some(MissionOutcome::Completed));
        assert_eq!(sum.overrides.len(), 1);
        assert_eq!(sum.overrides[0].override_reason.as_deref(), Some("gusts only"));
        assert_eq!(sum.crew, vec!["c1 (commander) at cmd-1", "p1 (pilot) at pilot-1"]);
        assert_eq!(sum.commands.len(), 1);
        assert_eq!(sum.alerts.len(), 1);
        assert_eq!(sum.core_version, skywin_proto::CORE_VERSION);
        assert!(sum.tlog.unwrap().ends_with("telemetry.tlog"));

        let list = r.list().unwrap();
        assert_eq!((list.len(), list[0].overrides), (1, 1));
    }

    #[test]
    fn operations_server_queue() {
        let r = Records::in_memory().unwrap();
        new(&r);
        // Open records are never sent.
        assert!(r.ops_due(10).unwrap().is_empty());
        r.close("R1", MissionOutcome::Completed, None, "p1", 5000).unwrap();
        let j = &r.ops_due(10).unwrap()[0];
        assert!(j.body && j.analysis.is_none() && j.log.is_none());

        // The log is queued for FlightLens: the server needs it and the analysis state too.
        r.enqueue_log("R1", "data/records/R1.tlog", "ab12", 2048).unwrap();
        let j = r.ops_due(10).unwrap().remove(0);
        assert_eq!(j.log.as_ref().map(|l| l.size_bytes), Some(2048));
        let key = j.analysis.clone().unwrap();
        assert!(key.starts_with("queued|"), "{key}");

        // A failure postpones the record; nothing is due until the retry time.
        r.ops_retry("R1", "server not reachable", 60_000).unwrap();
        assert!(r.ops_due(59_999).unwrap().is_empty());
        assert_eq!(r.ops_pending().unwrap(), 1);
        r.ops_body_sent("R1").unwrap();
        r.ops_analysis_sent("R1", &key).unwrap();
        r.ops_log_sent("R1").unwrap();
        assert!(r.ops_due(10).unwrap().is_empty());
        assert_eq!(r.ops_pending().unwrap(), 0);

        // A new FlightLens verdict is due again, alone.
        r.sync_done("R1", Some("ok"), Some(92), Some(0), Some(1), "http://fl/flights/1").unwrap();
        let j = r.ops_due(10).unwrap().remove(0);
        assert!(!j.body && j.log.is_none());
        assert!(j.analysis.unwrap().starts_with("done|ok|92|"));
    }

    #[test]
    fn closed_records_do_not_change() {
        let r = Records::in_memory().unwrap();
        new(&r);
        r.close("R1", MissionOutcome::Aborted, Some("weather"), "c1", 5).unwrap();
        assert!(r.save_step("R1", &step("props", StepStatus::Passed)).is_err());
        assert!(r.close("R1", MissionOutcome::Completed, None, "c1", 6).is_err());
        r.event("R1", 7, "alert", "late").unwrap();
        assert!(r.summary("R1").unwrap().alerts.is_empty());
        assert_eq!(r.summary("R1").unwrap().outcome_reason.as_deref(), Some("weather"));
    }

    #[test]
    fn sync_queue_lifecycle() {
        let r = Records::in_memory().unwrap();
        new(&r);
        r.enqueue_log("R1", "data/records/R1.tlog", "abc", 1234).unwrap();
        let due = r.due_sync(10).unwrap();
        assert_eq!((due.len(), due[0].state, due[0].aircraft_name.as_str()), (1, SyncState::Queued, "SW-01"));
        // FlightLens unreachable: wait until the retry time.
        r.sync_retry("R1", "connection refused", 5_000).unwrap();
        assert!(r.due_sync(4_000).unwrap().is_empty());
        assert_eq!(r.due_sync(5_000).unwrap()[0].attempts, 1);
        r.sync_uploaded("R1", "f-9").unwrap();
        assert_eq!(r.due_sync(0).unwrap()[0].state, SyncState::Analysing, "analysing jobs are always polled");
        r.sync_done("R1", Some("attention"), Some(82), Some(0), Some(2), "http://fl/flights/f-9").unwrap();
        assert!(r.due_sync(u64::MAX / 2).unwrap().is_empty());
        let log = r.summary("R1").unwrap().log.unwrap();
        assert_eq!((log.state, log.verdict.as_deref(), log.score), (SyncState::Done, Some("attention"), Some(82)));
        assert_eq!(r.list().unwrap()[0].verdict.as_deref(), Some("attention"));
    }

    #[test]
    fn version_1_store_is_migrated() {
        let dir = std::env::temp_dir().join(format!("skywin-mig-{}", skywin_proto::time::utc_us()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("records.db");
        {
            let c = Connection::open(&p).unwrap();
            c.execute_batch("CREATE TABLE records (id TEXT PRIMARY KEY, aircraft INTEGER NOT NULL, aircraft_name TEXT NOT NULL, station TEXT NOT NULL, core_version TEXT NOT NULL, procedure_id TEXT NOT NULL, procedure_name TEXT NOT NULL, procedure_version INTEGER NOT NULL, mission_json TEXT, tlog TEXT, started_utc_ms INTEGER NOT NULL, takeoff_utc_ms INTEGER, landing_utc_ms INTEGER, closed_utc_ms INTEGER, outcome TEXT, outcome_reason TEXT, closed_by TEXT); CREATE TABLE steps (record_id TEXT, ord INTEGER, step_id TEXT, state_json TEXT, PRIMARY KEY (record_id, step_id)); CREATE TABLE events (record_id TEXT, t_utc_ms INTEGER, kind TEXT, text TEXT); CREATE TABLE crew (record_id TEXT, who TEXT, PRIMARY KEY (record_id, who)); PRAGMA user_version = 1;").unwrap();
        }
        let r = Records::open(&p).unwrap();
        new(&r);
        r.add_battery("R1", "7").unwrap();
        assert_eq!(r.summary("R1").unwrap().batteries, vec!["7"]);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn newer_schema_is_refused() {
        let dir = std::env::temp_dir().join(format!("skywin-rec-{}", skywin_proto::time::utc_us()));
        let p = dir.join("records.db");
        drop(Records::open(&p).unwrap());
        Connection::open(&p).unwrap().execute_batch("PRAGMA user_version = 99;").unwrap();
        assert!(Records::open(&p).err().unwrap().contains("newer"));
        std::fs::remove_dir_all(dir).ok();
    }
}
