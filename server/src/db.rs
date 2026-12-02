//! PostgreSQL store of the operations server. Each station's audit log is kept as an unbroken
//! hash chain; closed records are immutable apart from their FlightLens analysis.

use serde_json::{json, Value};
use skywin_proto::api::{LogSync, RecordSummary, SyncState};
use skywin_recorder::AuditEntry;
use skywin_records::fleet::{Flight, History};
use std::collections::HashMap;
use tokio::sync::Mutex;
use tokio_postgres::{Client, NoTls};

pub type DbResult<T> = Result<T, DbError>;

#[derive(Debug)]
pub enum DbError {
    /// The request contradicts what the server holds (changed record, broken chain).
    Conflict(String),
    NotFound(String),
    /// Wrong station for this item.
    Forbidden(String),
    Pg(tokio_postgres::Error),
}

impl std::fmt::Display for DbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict(m) | Self::NotFound(m) | Self::Forbidden(m) => f.write_str(m),
            Self::Pg(e) => write!(f, "database: {e}"),
        }
    }
}

impl std::error::Error for DbError {}

impl From<tokio_postgres::Error> for DbError {
    fn from(e: tokio_postgres::Error) -> Self {
        Self::Pg(e)
    }
}

const MIGRATIONS: &[&str] = &[
    // 1: stations, audit, records, batteries, logs.
    "CREATE TABLE stations (
        name TEXT PRIMARY KEY,
        key_sha256 TEXT NOT NULL,
        created_utc_ms BIGINT NOT NULL,
        last_seen_utc_ms BIGINT
     );
     CREATE TABLE audit (
        station TEXT NOT NULL REFERENCES stations(name),
        seq BIGINT NOT NULL,
        t_utc_ms BIGINT NOT NULL,
        kind TEXT NOT NULL,
        username TEXT NOT NULL,
        aircraft SMALLINT,
        hash TEXT NOT NULL,
        entry JSONB NOT NULL,
        received_utc_ms BIGINT NOT NULL,
        PRIMARY KEY (station, seq)
     );
     CREATE TABLE records (
        id TEXT PRIMARY KEY,
        station TEXT NOT NULL REFERENCES stations(name),
        aircraft SMALLINT NOT NULL,
        aircraft_name TEXT NOT NULL,
        started_utc_ms BIGINT NOT NULL,
        takeoff_utc_ms BIGINT,
        landing_utc_ms BIGINT,
        closed_utc_ms BIGINT NOT NULL,
        flight_s DOUBLE PRECISION,
        outcome TEXT,
        body JSONB NOT NULL,
        body_sha256 TEXT NOT NULL,
        analysis JSONB,
        received_utc_ms BIGINT NOT NULL
     );
     CREATE INDEX records_aircraft ON records (aircraft_name, closed_utc_ms);
     CREATE TABLE record_batteries (
        record_id TEXT NOT NULL REFERENCES records(id),
        battery TEXT NOT NULL,
        PRIMARY KEY (record_id, battery)
     );
     CREATE TABLE logs (
        record_id TEXT PRIMARY KEY REFERENCES records(id),
        sha256 TEXT NOT NULL,
        size_bytes BIGINT NOT NULL,
        path TEXT NOT NULL,
        received_utc_ms BIGINT NOT NULL
     );",
    // 2: the software version each station last reported.
    "ALTER TABLE stations ADD COLUMN version TEXT;",
    // 3: FlightLens bridge jobs (the server sends logs stations could not).
    "CREATE TABLE flightlens_jobs (
        record_id TEXT PRIMARY KEY REFERENCES records(id),
        flightlens_id TEXT,
        attempts INT NOT NULL DEFAULT 0,
        next_try_utc_ms BIGINT NOT NULL DEFAULT 0,
        last_error TEXT,
        updated_utc_ms BIGINT NOT NULL
     );",
];

/// A flight log the server should send to FlightLens, or whose verdict it is waiting for.
#[derive(Debug, Clone)]
pub struct BridgeJob {
    pub record_id: String,
    pub aircraft_name: String,
    pub log_path: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub flightlens_id: Option<String>,
    pub attempts: u32,
}

pub struct Db {
    client: Mutex<Client>,
}

fn now() -> i64 {
    skywin_proto::time::utc_ms() as i64
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(bytes))
}

/// The immutable part of a closed record, and its fingerprint. The FlightLens analysis
/// (`log`) arrives later and is stored separately.
pub fn record_body(r: &RecordSummary) -> (Value, String) {
    let mut body = r.clone();
    body.log = None;
    let v = serde_json::to_value(&body).expect("serialisable");
    let sha = sha256_hex(&serde_json::to_vec(&v).expect("serialisable"));
    (v, sha)
}

impl Db {
    pub async fn connect(url: &str) -> anyhow::Result<Self> {
        // The database sits next to the server (same host or Docker network), so no TLS here.
        let (client, conn) = tokio_postgres::connect(url, NoTls).await.map_err(|e| anyhow::anyhow!("PostgreSQL at {}: {e}", redact(url)))?;
        tokio::spawn(async move {
            if let Err(e) = conn.await {
                tracing::error!(error = %e, "PostgreSQL connection closed");
            }
        });
        let db = Self { client: Mutex::new(client) };
        db.migrate().await?;
        Ok(db)
    }

    async fn migrate(&self) -> anyhow::Result<()> {
        let mut c = self.client.lock().await;
        c.batch_execute("CREATE TABLE IF NOT EXISTS schema_version (v INT NOT NULL)").await?;
        let v: i32 = c.query_opt("SELECT v FROM schema_version", &[]).await?.map_or(0, |r| r.get(0));
        if v as usize > MIGRATIONS.len() {
            anyhow::bail!("database schema {v} is newer than this server ({}); upgrade the server", MIGRATIONS.len());
        }
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(v as usize) {
            let tx = c.transaction().await?;
            tx.batch_execute(sql).await?;
            tx.execute("DELETE FROM schema_version", &[]).await?;
            tx.execute("INSERT INTO schema_version (v) VALUES ($1)", &[&((i + 1) as i32)]).await?;
            tx.commit().await?;
            tracing::info!(version = i + 1, "database schema migrated");
        }
        Ok(())
    }

    // ---- Stations --------------------------------------------------------------------------

    /// Register a station and return its new sync key (shown once; only its hash is stored).
    /// Re-registering replaces the key, e.g. after a lost laptop.
    pub async fn add_station(&self, name: &str) -> DbResult<String> {
        let mut raw = [0u8; 32];
        getrandom::getrandom(&mut raw).expect("system randomness");
        let key = hex::encode(raw);
        self.client
            .lock()
            .await
            .execute(
                "INSERT INTO stations (name, key_sha256, created_utc_ms) VALUES ($1, $2, $3)
                 ON CONFLICT (name) DO UPDATE SET key_sha256 = EXCLUDED.key_sha256",
                &[&name, &sha256_hex(key.as_bytes()), &now()],
            )
            .await?;
        Ok(key)
    }

    /// True when `key` is this station's current sync key. Records the contact and the
    /// station's software version.
    pub async fn check_station(&self, name: &str, key: &str, version: Option<&str>) -> DbResult<bool> {
        let c = self.client.lock().await;
        let row = c.query_opt("SELECT key_sha256 FROM stations WHERE name = $1", &[&name]).await?;
        let ok = row.is_some_and(|r| r.get::<_, String>(0) == sha256_hex(key.as_bytes()));
        if ok {
            c.execute(
                "UPDATE stations SET last_seen_utc_ms = $2, version = COALESCE($3, version) WHERE name = $1",
                &[&name, &now(), &version],
            )
            .await?;
        }
        Ok(ok)
    }

    pub async fn stations(&self) -> DbResult<Value> {
        let rows = self
            .client
            .lock()
            .await
            .query(
                "SELECT s.name, s.created_utc_ms, s.last_seen_utc_ms,
                        (SELECT COUNT(*) FROM audit a WHERE a.station = s.name),
                        (SELECT COUNT(*) FROM records r WHERE r.station = s.name),
                        s.version,
                        (SELECT MAX(t_utc_ms) FROM audit a WHERE a.station = s.name)
                 FROM stations s ORDER BY s.name",
                &[],
            )
            .await?;
        Ok(Value::Array(
            rows.iter()
                .map(|r| {
                    json!({
                        "name": r.get::<_, String>(0),
                        "created_utc_ms": r.get::<_, i64>(1),
                        "last_seen_utc_ms": r.get::<_, Option<i64>>(2),
                        "audit_entries": r.get::<_, i64>(3),
                        "records": r.get::<_, i64>(4),
                        "version": r.get::<_, Option<String>>(5),
                        "last_audit_utc_ms": r.get::<_, Option<i64>>(6),
                    })
                })
                .collect(),
        ))
    }

    // ---- Audit ------------------------------------------------------------------------------

    /// How much of this station's chain the server holds: (entries, last hash).
    pub async fn audit_position(&self, station: &str) -> DbResult<(u64, String)> {
        let c = self.client.lock().await;
        let row = c.query_opt("SELECT seq, hash FROM audit WHERE station = $1 ORDER BY seq DESC LIMIT 1", &[&station]).await?;
        Ok(match row {
            Some(r) => (r.get::<_, i64>(0) as u64 + 1, r.get(1)),
            None => (0, skywin_recorder::GENESIS.to_string()),
        })
    }

    /// Extend the station's chain. Every entry must follow the last one held and be unedited;
    /// otherwise nothing is stored.
    pub async fn append_audit(&self, station: &str, entries: &[AuditEntry]) -> DbResult<(u64, String)> {
        let (mut count, mut last) = self.audit_position(station).await?;
        // A batch the server already has (lost answer, retry) is accepted as is.
        let skip = entries.iter().take_while(|e| e.seq < count).count();
        for e in &entries[..skip] {
            let c = self.client.lock().await;
            let held: Option<String> = c
                .query_opt("SELECT hash FROM audit WHERE station = $1 AND seq = $2", &[&station, &(e.seq as i64)])
                .await?
                .map(|r| r.get(0));
            if held.as_deref() != Some(e.hash.as_str()) {
                return Err(DbError::Conflict(format!("audit entry {} differs from the copy the server holds", e.seq)));
            }
        }
        let mut c = self.client.lock().await;
        let tx = c.transaction().await?;
        let received = now();
        for e in &entries[skip..] {
            skywin_recorder::check_next(&last, count, e).map_err(|m| DbError::Conflict(format!("audit chain broken: {m}")))?;
            tx.execute(
                "INSERT INTO audit (station, seq, t_utc_ms, kind, username, aircraft, hash, entry, received_utc_ms)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
                &[
                    &station,
                    &(e.seq as i64),
                    &(e.t_utc_ms as i64),
                    &e.kind,
                    &e.actor.username,
                    &e.aircraft.map(|a| a as i16),
                    &e.hash,
                    &serde_json::to_value(e).expect("serialisable"),
                    &received,
                ],
            )
            .await?;
            count += 1;
            last = e.hash.clone();
        }
        tx.commit().await?;
        Ok((count, last))
    }

    pub async fn audit(&self, station: &str, from: u64, limit: i64) -> DbResult<Vec<Value>> {
        let rows = self
            .client
            .lock()
            .await
            .query(
                "SELECT entry FROM audit WHERE station = $1 AND seq >= $2 ORDER BY seq LIMIT $3",
                &[&station, &(from as i64), &limit],
            )
            .await?;
        Ok(rows.iter().map(|r| r.get(0)).collect())
    }

    // ---- Records ----------------------------------------------------------------------------

    /// Store a closed record from `station`. The same record again is fine (retries); a
    /// different one under the same id is refused, because closed records never change.
    pub async fn put_record(&self, station: &str, r: &RecordSummary) -> DbResult<bool> {
        if r.station != station {
            return Err(DbError::Forbidden(format!("record {} belongs to station {}, not {station}", r.id, r.station)));
        }
        let Some(closed) = r.closed_utc_ms else {
            return Err(DbError::Conflict(format!("record {} is still open; only closed records are synced", r.id)));
        };
        let (body, sha) = record_body(r);
        let analysis = r.log.as_ref().map(|l| serde_json::to_value(l).expect("serialisable"));
        let mut c = self.client.lock().await;
        let held: Option<String> = c.query_opt("SELECT body_sha256 FROM records WHERE id = $1", &[&r.id]).await?.map(|x| x.get(0));
        if let Some(h) = held {
            if h != sha {
                return Err(DbError::Conflict(format!("record {} differs from the copy the server holds; closed records never change", r.id)));
            }
            if analysis.is_some() {
                c.execute("UPDATE records SET analysis = $2 WHERE id = $1", &[&r.id, &analysis]).await?;
            }
            return Ok(false);
        }
        let tx = c.transaction().await?;
        tx.execute(
            "INSERT INTO records (id, station, aircraft, aircraft_name, started_utc_ms, takeoff_utc_ms, landing_utc_ms,
                                  closed_utc_ms, flight_s, outcome, body, body_sha256, analysis, received_utc_ms)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
            &[
                &r.id,
                &station,
                &(r.aircraft as i16),
                &r.aircraft_name,
                &(r.started_utc_ms as i64),
                &r.takeoff_utc_ms.map(|t| t as i64),
                &r.landing_utc_ms.map(|t| t as i64),
                &(closed as i64),
                &r.flight_duration_s.map(f64::from),
                &r.outcome.map(|o| serde_json::to_value(o).expect("serialisable").as_str().unwrap_or("").to_string()),
                &body,
                &sha,
                &analysis,
                &now(),
            ],
        )
        .await?;
        for b in &r.batteries {
            tx.execute("INSERT INTO record_batteries (record_id, battery) VALUES ($1, $2) ON CONFLICT DO NOTHING", &[&r.id, b]).await?;
        }
        tx.commit().await?;
        Ok(true)
    }

    async fn record_station(&self, id: &str) -> DbResult<String> {
        self.client
            .lock()
            .await
            .query_opt("SELECT station FROM records WHERE id = $1", &[&id])
            .await?
            .map(|r| r.get(0))
            .ok_or_else(|| DbError::NotFound(format!("no record {id} on the server yet; send the record first")))
    }

    async fn own_record(&self, station: &str, id: &str) -> DbResult<()> {
        let owner = self.record_station(id).await?;
        if owner != station {
            return Err(DbError::Forbidden(format!("record {id} belongs to station {owner}")));
        }
        Ok(())
    }

    /// A station's analysis. A final one (done or failed) is never replaced by one that is
    /// still waiting: the server may already have the verdict from FlightLens.
    pub async fn put_analysis(&self, station: &str, id: &str, a: &LogSync) -> DbResult<()> {
        self.own_record(station, id).await?;
        let v = serde_json::to_value(a).expect("serialisable");
        let is_final = matches!(a.state, SyncState::Done | SyncState::Failed);
        self.client
            .lock()
            .await
            .execute(
                "UPDATE records SET analysis = $2 WHERE id = $1
                 AND ($3 OR analysis IS NULL OR COALESCE(analysis->>'state', '') NOT IN ('done', 'failed'))",
                &[&id, &v, &is_final],
            )
            .await?;
        Ok(())
    }

    /// The server's own analysis (FlightLens bridge).
    pub async fn set_analysis(&self, id: &str, a: &LogSync) -> DbResult<()> {
        let v = serde_json::to_value(a).expect("serialisable");
        self.client.lock().await.execute("UPDATE records SET analysis = $2 WHERE id = $1", &[&id, &v]).await?;
        Ok(())
    }

    /// Final analyses of this station's records among `ids`, for the station to write back.
    pub async fn final_analyses(&self, station: &str, ids: &[String]) -> DbResult<Vec<Value>> {
        let rows = self
            .client
            .lock()
            .await
            .query(
                "SELECT id, analysis FROM records WHERE station = $1 AND id = ANY($2)
                 AND analysis->>'state' IN ('done', 'failed')",
                &[&station, &ids],
            )
            .await?;
        Ok(rows.iter().map(|r| json!({ "record_id": r.get::<_, String>(0), "analysis": r.get::<_, Value>(1) })).collect())
    }

    /// Logs held here that no one has sent to FlightLens (the station's analysis is missing or
    /// still queued), plus the ones the server is waiting on, whose time has come.
    pub async fn bridge_due(&self, now: u64) -> DbResult<Vec<BridgeJob>> {
        let rows = self
            .client
            .lock()
            .await
            .query(
                "SELECT r.id, r.aircraft_name, l.path, l.sha256, l.size_bytes, j.flightlens_id, COALESCE(j.attempts, 0)
                 FROM records r JOIN logs l ON l.record_id = r.id
                 LEFT JOIN flightlens_jobs j ON j.record_id = r.id
                 WHERE (r.analysis IS NULL OR r.analysis->>'state' = 'queued')
                   AND (j.flightlens_id IS NOT NULL OR COALESCE(j.next_try_utc_ms, 0) <= $1)
                 ORDER BY r.closed_utc_ms LIMIT 50",
                &[&(now as i64)],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| BridgeJob {
                record_id: r.get(0),
                aircraft_name: r.get(1),
                log_path: r.get(2),
                sha256: r.get(3),
                size_bytes: r.get::<_, i64>(4) as u64,
                flightlens_id: r.get(5),
                attempts: r.get::<_, i32>(6) as u32,
            })
            .collect())
    }

    pub async fn bridge_uploaded(&self, id: &str, flightlens_id: &str) -> DbResult<()> {
        self.client
            .lock()
            .await
            .execute(
                "INSERT INTO flightlens_jobs (record_id, flightlens_id, updated_utc_ms) VALUES ($1, $2, $3)
                 ON CONFLICT (record_id) DO UPDATE SET flightlens_id = $2, last_error = NULL, updated_utc_ms = $3",
                &[&id, &flightlens_id, &now()],
            )
            .await?;
        Ok(())
    }

    pub async fn bridge_retry(&self, id: &str, error: &str, next_try: u64) -> DbResult<()> {
        self.client
            .lock()
            .await
            .execute(
                "INSERT INTO flightlens_jobs (record_id, attempts, next_try_utc_ms, last_error, updated_utc_ms) VALUES ($1, 1, $2, $3, $4)
                 ON CONFLICT (record_id) DO UPDATE SET attempts = flightlens_jobs.attempts + 1, next_try_utc_ms = $2, last_error = $3, updated_utc_ms = $4",
                &[&id, &(next_try as i64), &error, &now()],
            )
            .await?;
        Ok(())
    }

    /// The bridge's state for the operations pages: logs waiting, and the latest error.
    pub async fn bridge_status(&self) -> DbResult<Value> {
        let c = self.client.lock().await;
        let waiting: i64 = c
            .query_one(
                "SELECT COUNT(*) FROM records r JOIN logs l ON l.record_id = r.id
                 WHERE r.analysis IS NULL OR r.analysis->>'state' = 'queued'",
                &[],
            )
            .await?
            .get(0);
        let error: Option<String> = c
            .query_opt("SELECT last_error FROM flightlens_jobs WHERE last_error IS NOT NULL ORDER BY updated_utc_ms DESC LIMIT 1", &[])
            .await?
            .and_then(|r| r.get(0));
        Ok(json!({ "waiting": waiting, "last_error": error }))
    }

    /// The log already held for this record, if any: (sha256, path).
    pub async fn log(&self, id: &str) -> DbResult<Option<(String, String)>> {
        Ok(self
            .client
            .lock()
            .await
            .query_opt("SELECT sha256, path FROM logs WHERE record_id = $1", &[&id])
            .await?
            .map(|r| (r.get(0), r.get(1))))
    }

    pub async fn check_log_owner(&self, station: &str, id: &str) -> DbResult<()> {
        self.own_record(station, id).await
    }

    pub async fn put_log(&self, id: &str, sha: &str, size: u64, path: &str) -> DbResult<()> {
        self.client
            .lock()
            .await
            .execute(
                "INSERT INTO logs (record_id, sha256, size_bytes, path, received_utc_ms) VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (record_id) DO NOTHING",
                &[&id, &sha, &(size as i64), &path, &now()],
            )
            .await?;
        Ok(())
    }

    pub async fn records(&self, station: Option<&str>, aircraft: Option<&str>, limit: i64) -> DbResult<Vec<Value>> {
        let rows = self
            .client
            .lock()
            .await
            .query(
                "SELECT r.id, r.station, r.aircraft_name, r.started_utc_ms, r.takeoff_utc_ms, r.closed_utc_ms, r.flight_s,
                        r.outcome, r.analysis->>'verdict', r.analysis->>'state', l.sha256 IS NOT NULL
                 FROM records r LEFT JOIN logs l ON l.record_id = r.id
                 WHERE ($1::TEXT IS NULL OR r.station = $1) AND ($2::TEXT IS NULL OR r.aircraft_name = $2)
                 ORDER BY r.closed_utc_ms DESC LIMIT $3",
                &[&station, &aircraft, &limit],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| {
                json!({
                    "id": r.get::<_, String>(0),
                    "station": r.get::<_, String>(1),
                    "aircraft_name": r.get::<_, String>(2),
                    "started_utc_ms": r.get::<_, i64>(3),
                    "takeoff_utc_ms": r.get::<_, Option<i64>>(4),
                    "closed_utc_ms": r.get::<_, i64>(5),
                    "flight_s": r.get::<_, Option<f64>>(6),
                    "outcome": r.get::<_, Option<String>>(7),
                    "verdict": r.get::<_, Option<String>>(8),
                    "analysis_state": r.get::<_, Option<String>>(9),
                    "has_log": r.get::<_, bool>(10),
                })
            })
            .collect())
    }

    pub async fn record(&self, id: &str) -> DbResult<Value> {
        let row = self
            .client
            .lock()
            .await
            .query_opt(
                "SELECT r.body, r.analysis, r.received_utc_ms, l.sha256, l.size_bytes
                 FROM records r LEFT JOIN logs l ON l.record_id = r.id WHERE r.id = $1",
                &[&id],
            )
            .await?
            .ok_or_else(|| DbError::NotFound(format!("no record {id}")))?;
        let mut body: Value = row.get(0);
        body["log"] = row.get::<_, Option<Value>>(1).unwrap_or(Value::Null);
        Ok(json!({
            "record": body,
            "received_utc_ms": row.get::<_, i64>(2),
            "log_file": row.get::<_, Option<String>>(3).map(|sha| json!({"sha256": sha, "size_bytes": row.get::<_, Option<i64>>(4)})),
        }))
    }

    /// Every flown flight across all stations, oldest first (for the fleet view).
    pub async fn flights(&self) -> DbResult<Vec<Flight>> {
        let rows = self
            .client
            .lock()
            .await
            .query(
                "SELECT r.aircraft_name, r.takeoff_utc_ms, r.landing_utc_ms, r.analysis->>'verdict', r.analysis->>'report_url',
                        ARRAY(SELECT b.battery FROM record_batteries b WHERE b.record_id = r.id ORDER BY b.battery)
                 FROM records r WHERE r.takeoff_utc_ms IS NOT NULL ORDER BY r.takeoff_utc_ms, r.id",
                &[],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| Flight {
                aircraft: r.get(0),
                takeoff: r.get::<_, i64>(1) as u64,
                landing: r.get::<_, Option<i64>>(2).map(|x| x as u64),
                verdict: r.get(3),
                report: r.get(4),
                batteries: r.get(5),
            })
            .collect())
    }

    /// Which stations have flown each aircraft.
    pub async fn aircraft_stations(&self) -> DbResult<HashMap<String, Vec<String>>> {
        let rows = self
            .client
            .lock()
            .await
            .query("SELECT aircraft_name, ARRAY_AGG(DISTINCT station ORDER BY station) FROM records GROUP BY aircraft_name", &[])
            .await?;
        Ok(rows.iter().map(|r| (r.get(0), r.get(1))).collect())
    }

    /// Maintenance as recorded at the stations. Stations audit every "mark done" and every
    /// change of service status, so the server rebuilds the history from the audit entries it
    /// holds, across all stations, in time order (the latest status wins).
    pub async fn maintenance_history(&self) -> DbResult<History> {
        let rows = self
            .client
            .lock()
            .await
            .query(
                "SELECT kind, t_utc_ms, entry->'detail' FROM audit
                 WHERE kind IN ('maintenance_done', 'maintenance_status')
                 ORDER BY t_utc_ms, station, seq",
                &[],
            )
            .await?;
        let mut h = History::default();
        for r in &rows {
            let kind: String = r.get(0);
            let t = r.get::<_, i64>(1) as u64;
            let d: Value = r.get(2);
            let Some(aircraft) = d["aircraft"].as_str() else { continue };
            match kind.as_str() {
                "maintenance_done" => {
                    if let Some(item) = d["item"].as_str() {
                        h.done(aircraft, item, t);
                    }
                }
                _ => {
                    let on = d["in_maintenance"].as_bool().unwrap_or(false);
                    h.status.insert(aircraft.to_string(), (on, d["note"].as_str().map(String::from)));
                }
            }
        }
        Ok(h)
    }
}

/// Hide the password in a connection string for logs and errors.
pub fn redact(url: &str) -> String {
    match (url.find("://"), url.rfind('@')) {
        (Some(s), Some(at)) if at > s => {
            let creds = &url[s + 3..at];
            match creds.split_once(':') {
                Some((user, _)) => format!("{}{user}:***{}", &url[..s + 3], &url[at..]),
                None => url.to_string(),
            }
        }
        // key=value form: hide password=...
        _ => url
            .split_whitespace()
            .map(|kv| if kv.to_ascii_lowercase().starts_with("password=") { "password=***" } else { kv })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_never_logged() {
        assert_eq!(redact("postgres://skywin:s3cret@db:5432/skywin"), "postgres://skywin:***@db:5432/skywin");
        assert_eq!(redact("postgres://skywin@db/skywin"), "postgres://skywin@db/skywin");
        assert_eq!(redact("host=db user=skywin"), "host=db user=skywin");
        assert_eq!(redact("host=db user=skywin password=s3cret"), "host=db user=skywin password=***");
    }
}
