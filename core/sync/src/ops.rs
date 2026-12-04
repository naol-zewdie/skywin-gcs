//! Operations-server sync (phase 4): closed mission records, their FlightLens analysis, flight
//! logs and the audit log go to the operations server whenever it is reachable.
//!
//! Everything waits in the station's SQLite and audit file while the server is away, so a
//! restart loses nothing, and flying never depends on the server. Every upload is idempotent:
//! a retry after a lost answer changes nothing on the server.

use serde::Deserialize;
use serde_json::{json, Value};
use skywin_proto::api::{LogSync, OpsSyncStatus, SyncState};
use skywin_records::{OpsJob, Records};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Audit entries per request.
const AUDIT_BATCH: usize = 500;

#[derive(Debug, Clone, Deserialize)]
pub struct OpsServerConfig {
    /// e.g. https://ops.skywin.local:8720
    pub url: String,
    /// File holding this station's sync key (from `skywin-server stations add`).
    pub key_file: PathBuf,
    /// Certificate (or internal CA) the server's TLS certificate must chain to.
    #[serde(default)]
    pub ca_file: Option<PathBuf>,
    #[serde(default = "default_poll")]
    pub poll_s: u64,
    #[serde(default = "default_backoff")]
    pub max_backoff_s: u64,
}

fn read_key(cfg: &OpsServerConfig) -> anyhow::Result<String> {
    let key = std::fs::read_to_string(&cfg.key_file)
        .map_err(|e| anyhow::anyhow!("ops_server: cannot read key_file {}: {e}", cfg.key_file.display()))?
        .trim()
        .to_string();
    if key.is_empty() {
        anyhow::bail!("ops_server: key_file {} is empty", cfg.key_file.display());
    }
    Ok(key)
}

/// The connection for the live feed (`POST /api/sync/live`, see `skywin_proto::live`): the
/// same server, sync key and TLS settings as the sync, but no overall timeout, because the
/// upload lasts as long as the station is up.
#[derive(Clone)]
pub struct LiveLink {
    http: reqwest::Client,
    url: String,
    key: String,
    station: String,
}

impl LiveLink {
    pub fn new(cfg: &OpsServerConfig, station: &str) -> anyhow::Result<Self> {
        cfg.validate()?;
        skywin_tls::install_default_provider();
        let key = read_key(cfg)?;
        let mut b = reqwest::Client::builder().connect_timeout(Duration::from_secs(10)).tcp_keepalive(Duration::from_secs(15));
        if let Some(ca) = &cfg.ca_file {
            b = b.use_preconfigured_tls(skywin_tls::client_config(ca)?);
        }
        Ok(Self { http: b.build()?, url: cfg.url.trim_end_matches('/').to_string(), key, station: station.into() })
    }

    /// Stream encoded live frames to the server until `frames` closes or the connection fails.
    /// Ends with the server's answer: `Ok` when the server closed the feed normally.
    pub async fn stream(&self, frames: tokio::sync::mpsc::Receiver<Vec<u8>>) -> Result<(), String> {
        let body = futures_util::stream::unfold(frames, |mut rx| async move { rx.recv().await.map(|b| (Ok::<_, std::io::Error>(b), rx)) });
        let resp = self.post(reqwest::Body::wrap_stream(body)).send().await.map_err(|e| format!("operations server not reachable: {e}"))?;
        let status = resp.status();
        if status.is_success() {
            Ok(())
        } else {
            Err(format!("operations server answered {status}: {}", resp.text().await.unwrap_or_default()))
        }
    }

    /// Aircraft whose video someone on the server is watching. Video goes up only for those,
    /// so the uplink carries no video nobody sees.
    pub async fn wanted(&self) -> Result<Vec<u8>, String> {
        let resp = self
            .http
            .get(format!("{}/api/sync/live/wanted", self.url))
            .bearer_auth(&self.key)
            .header("x-skywin-station", &self.station)
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|e| format!("operations server not reachable: {e}"))?;
        let v: Value = resp.error_for_status().map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
        Ok(v["video"].as_array().map(|a| a.iter().filter_map(|x| x.as_u64().map(|n| n as u8)).collect()).unwrap_or_default())
    }

    fn post(&self, body: reqwest::Body) -> reqwest::RequestBuilder {
        self.http
            .post(format!("{}/api/sync/live", self.url))
            .bearer_auth(&self.key)
            .header("x-skywin-station", &self.station)
            .header("x-skywin-version", skywin_proto::CORE_VERSION)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(body)
    }
}

fn default_poll() -> u64 {
    10
}
fn default_backoff() -> u64 {
    300
}

impl OpsServerConfig {
    /// Sync keys and records never cross a network in the clear (SE-04).
    pub fn validate(&self) -> anyhow::Result<()> {
        let url = self.url.trim_end_matches('/');
        let rest = if let Some(r) = url.strip_prefix("https://") {
            if self.ca_file.is_none() {
                anyhow::bail!("ops_server: give ca_file, the server certificate (or CA) to trust");
            }
            r
        } else if let Some(r) = url.strip_prefix("http://") {
            let host_port = r.split('/').next().unwrap_or("");
            let with_port = if host_port.contains(':') { host_port.to_string() } else { format!("{host_port}:80") };
            if !skywin_tls::listen_is_local(&with_port) {
                anyhow::bail!("ops_server: {url} is not on this machine, so it must be https://");
            }
            r
        } else {
            anyhow::bail!("ops_server: url must start with https:// (or http:// on this machine)");
        };
        if rest.is_empty() {
            anyhow::bail!("ops_server: url has no host");
        }
        Ok(())
    }
}

enum Failure {
    /// Network or server trouble: try again with backoff.
    Unreachable(String),
    /// The server refused this item (conflict, bad data): retry slowly, tell the operator.
    Refused(String),
}

pub struct OpsAgent {
    records: Arc<Mutex<Records>>,
    audit_path: PathBuf,
    station: String,
    cfg: OpsServerConfig,
    key: String,
    http: reqwest::Client,
    status: Arc<Mutex<Option<OpsSyncStatus>>>,
}

impl OpsAgent {
    /// `status` is shared with the core, which puts it into every snapshot.
    pub fn new(
        records: Arc<Mutex<Records>>,
        audit_path: PathBuf,
        station: &str,
        cfg: OpsServerConfig,
        status: Arc<Mutex<Option<OpsSyncStatus>>>,
    ) -> anyhow::Result<Self> {
        cfg.validate()?;
        skywin_tls::install_default_provider();
        let key = read_key(&cfg)?;
        let mut b = reqwest::Client::builder().timeout(Duration::from_secs(120)).connect_timeout(Duration::from_secs(10));
        if let Some(ca) = &cfg.ca_file {
            b = b.use_preconfigured_tls(skywin_tls::client_config(ca)?);
        }
        let http = b.build()?;
        *status.lock().unwrap() = Some(OpsSyncStatus { url: cfg.url.clone(), ..Default::default() });
        Ok(Self { records, audit_path, station: station.into(), cfg, key, http, status })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.cfg.url.trim_end_matches('/'))
    }

    fn req(&self, m: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http.request(m, self.url(path)).bearer_auth(&self.key).header("x-skywin-station", &self.station).header("x-skywin-version", skywin_proto::CORE_VERSION)
    }

    fn backoff(&self, attempts: u32) -> u64 {
        (5_000u64 << attempts.min(10)).min(self.cfg.max_backoff_s * 1000)
    }

    async fn send(&self, rb: reqwest::RequestBuilder) -> Result<Value, Failure> {
        let resp = rb.send().await.map_err(|e| Failure::Unreachable(format!("operations server not reachable: {e}")))?;
        let status = resp.status();
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        let msg = body["error"].as_str().unwrap_or("").to_string();
        match status.as_u16() {
            200..=299 => Ok(body),
            401 | 403 => Err(Failure::Refused(format!("operations server refused this station ({status}): {msg}"))),
            400 | 404 | 409 | 413 | 422 => Err(Failure::Refused(format!("operations server refused ({status}): {msg}"))),
            _ => Err(Failure::Unreachable(format!("operations server failing ({status}): {msg}"))),
        }
    }

    fn set_status(&self, f: impl FnOnce(&mut OpsSyncStatus)) {
        if let Some(s) = self.status.lock().unwrap().as_mut() {
            f(s);
        }
    }

    /// Deliver the audit log from where the server's copy ends. Returns entries sent.
    async fn audit(&self) -> Result<u64, Failure> {
        let pos = self.send(self.req(reqwest::Method::GET, "/api/sync/audit")).await?;
        let mut count = pos["count"].as_u64().unwrap_or(0);
        let mut last = pos["last_hash"].as_str().unwrap_or(skywin_recorder::GENESIS).to_string();
        // The server's copy must be a prefix of ours, or something is badly wrong (a reset
        // station, or tampering): never paper over it.
        if count > 0 {
            let ours = skywin_recorder::read_from(&self.audit_path, count - 1, 1).map_err(|e| Failure::Refused(e.to_string()))?;
            match ours.first() {
                Some(e) if e.seq == count - 1 && e.hash == last => {}
                Some(_) => return Err(Failure::Refused(format!("audit log differs from the server's copy at entry {}", count - 1))),
                None => return Err(Failure::Refused(format!("the server holds {count} audit entries, this station fewer"))),
            }
        }
        let mut sent = 0;
        loop {
            let batch = skywin_recorder::read_from(&self.audit_path, count, AUDIT_BATCH).map_err(|e| Failure::Refused(e.to_string()))?;
            if batch.is_empty() {
                self.set_status(|s| s.audit_behind = Some(0));
                return Ok(sent);
            }
            let n = batch.len() as u64;
            let r = self.send(self.req(reqwest::Method::POST, "/api/sync/audit").json(&json!({ "entries": batch }))).await?;
            let new_count = r["count"].as_u64().unwrap_or(count);
            if new_count != count + n {
                return Err(Failure::Refused(format!("server stored audit up to {new_count}, expected {}", count + n)));
            }
            count = new_count;
            last = r["last_hash"].as_str().unwrap_or(&last).to_string();
            sent += n;
        }
    }

    async fn record(&self, job: &OpsJob) -> Result<(), Failure> {
        let id = &job.record_id;
        let local = |e: String| Failure::Refused(format!("record {id}: {e}"));
        if job.body {
            let summary = self.records.lock().unwrap().summary(id).map_err(local)?;
            self.send(self.req(reqwest::Method::PUT, &format!("/api/sync/records/{id}")).json(&summary)).await?;
            let r = self.records.lock().unwrap();
            r.ops_body_sent(id).map_err(local)?;
            // The record carried its analysis as it was when read.
            if let (Some(key), Some(_)) = (&job.analysis, &summary.log) {
                r.ops_analysis_sent(id, key).map_err(local)?;
            }
        } else if let Some(key) = &job.analysis {
            let log = self.records.lock().unwrap().log_sync(id).map_err(local)?;
            if let Some(log) = log {
                self.send(self.req(reqwest::Method::PUT, &format!("/api/sync/records/{id}/analysis")).json(&log)).await?;
            }
            self.records.lock().unwrap().ops_analysis_sent(id, key).map_err(local)?;
        }
        if let Some(log) = &job.log {
            let bytes = match tokio::fs::read(&log.path).await {
                Ok(b) => b,
                Err(e) => return Err(local(format!("flight log {} unreadable: {e}", log.path))),
            };
            self.send(
                self.req(reqwest::Method::PUT, &format!("/api/sync/records/{id}/log"))
                    .header("x-sha256", &log.sha256)
                    .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
                    .body(bytes),
            )
            .await?;
            self.records.lock().unwrap().ops_log_sent(id).map_err(local)?;
        }
        Ok(())
    }

    /// Verdicts the server got from FlightLens for logs this station could not send there
    /// itself. Written into the record exactly as if this station had polled FlightLens.
    async fn server_verdicts(&self) -> Result<usize, Failure> {
        let ids = self.records.lock().unwrap().awaiting_server_verdict().unwrap_or_default();
        if ids.is_empty() {
            return Ok(0);
        }
        let answer = self.send(self.req(reqwest::Method::GET, &format!("/api/sync/analyses?ids={}", ids.join(",")))).await?;
        let mut n = 0;
        for a in answer.as_array().into_iter().flatten() {
            let (Some(id), Ok(log)) = (a["record_id"].as_str(), serde_json::from_value::<LogSync>(a["analysis"].clone())) else { continue };
            if !ids.iter().any(|x| x == id) {
                continue;
            }
            let r = self.records.lock().unwrap();
            let done = match log.state {
                SyncState::Done => r.sync_done(id, log.verdict.as_deref(), log.score, log.problems, log.attentions, log.report_url.as_deref().unwrap_or("")),
                SyncState::Failed => r.sync_failed(id, log.last_error.as_deref().unwrap_or("FlightLens could not analyse the log")),
                _ => continue,
            };
            if done.is_ok() {
                tracing::info!(record = %id, verdict = ?log.verdict, "FlightLens verdict received through the operations server");
                n += 1;
            }
        }
        Ok(n)
    }

    /// One pass: audit first, then every due record. Returns records delivered.
    pub async fn step(&self) -> usize {
        let now = skywin_proto::time::utc_ms();
        let mut last_error: Option<String> = None;
        let mut reachable = true;
        match self.audit().await {
            Ok(_) => {}
            Err(Failure::Unreachable(e)) => {
                self.set_status(|s| {
                    s.reachable = Some(false);
                    s.last_error = Some(e.clone());
                    s.audit_behind = None;
                });
                self.refresh_pending();
                tracing::debug!(error = %e, "operations server sync postponed");
                return 0;
            }
            Err(Failure::Refused(e)) => {
                tracing::warn!(error = %e, "audit log not delivered");
                self.set_status(|s| s.audit_behind = None);
                last_error = Some(e);
            }
        }
        let jobs = match self.records.lock().unwrap().ops_due(now) {
            Ok(j) => j,
            Err(e) => {
                tracing::error!(error = %e, "record store unreadable");
                return 0;
            }
        };
        let mut delivered = 0;
        for job in jobs {
            match self.record(&job).await {
                Ok(()) => delivered += 1,
                Err(f) => {
                    let (e, slow) = match f {
                        Failure::Unreachable(e) => {
                            reachable = false;
                            (e, false)
                        }
                        Failure::Refused(e) => (e, true),
                    };
                    // A refused record waits the longest backoff: it needs a person, not a retry.
                    let wait = if slow { self.cfg.max_backoff_s * 1000 } else { self.backoff(job.attempts) };
                    let _ = self.records.lock().unwrap().ops_retry(&job.record_id, &e, now + wait);
                    tracing::warn!(record = %job.record_id, error = %e, "record not delivered");
                    last_error = Some(e);
                    if !reachable {
                        break;
                    }
                }
            }
        }
        if reachable {
            match self.server_verdicts().await {
                Ok(_) => {}
                Err(Failure::Unreachable(e)) => {
                    reachable = false;
                    last_error = Some(e);
                }
                Err(Failure::Refused(e)) => tracing::warn!(error = %e, "verdicts from the operations server not read"),
            }
        }
        self.set_status(|s| {
            s.reachable = Some(reachable);
            if reachable && last_error.is_none() {
                s.last_ok_utc_ms = Some(now);
            }
            s.last_error = last_error;
        });
        self.refresh_pending();
        delivered
    }

    fn refresh_pending(&self) {
        let n = self.records.lock().unwrap().ops_pending().unwrap_or(0);
        self.set_status(|s| s.pending_records = n);
    }

    pub async fn run(self) {
        let every = Duration::from_secs(self.cfg.poll_s.max(1));
        loop {
            self.step().await;
            tokio::time::sleep(every).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(url: &str, ca: bool) -> OpsServerConfig {
        OpsServerConfig { url: url.into(), key_file: "k".into(), ca_file: ca.then(|| "ca.pem".into()), poll_s: 10, max_backoff_s: 300 }
    }

    #[test]
    fn sync_needs_tls_off_this_machine() {
        cfg("https://ops.skywin.local:8720", true).validate().unwrap();
        cfg("http://127.0.0.1:8720", false).validate().unwrap();
        cfg("http://localhost:8720/", false).validate().unwrap();
        assert!(cfg("https://ops.skywin.local:8720", false).validate().is_err(), "https needs the CA");
        assert!(cfg("http://ops.skywin.local:8720", false).validate().is_err(), "plain http off this machine");
        assert!(cfg("http://192.168.1.5:8720", false).validate().is_err());
        assert!(cfg("ftp://x", false).validate().is_err());
    }
}
