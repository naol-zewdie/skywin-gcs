//! Sync agent (DP-02): flight logs reach FlightLens without anyone remembering to upload them.
//!
//! Closed records queue their flight log (SQLite, so a restart loses nothing). When FlightLens
//! is reachable the log is posted to its upload API (`POST /api/logs`), the aircraft label is
//! set, and the verdict is polled (`GET /api/flights/{id}`) and written back into the record.
//! Network failures retry with backoff, forever; only answers FlightLens gives as final
//! (unsupported file, analysis failed) mark a log failed.

pub mod ops;

use serde::Deserialize;
use serde_json::Value;
use skywin_proto::api::SyncState;
use skywin_records::{Records, SyncJob};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Deserialize)]
pub struct FlightLensConfig {
    /// FlightLens server, e.g. http://ops-server:3001
    pub url: String,
    /// Base for report links shown to operators (defaults to `url`).
    #[serde(default)]
    pub report_base: Option<String>,
    #[serde(default = "default_poll")]
    pub poll_s: u64,
    #[serde(default = "default_backoff")]
    pub max_backoff_s: u64,
}

fn default_poll() -> u64 {
    5
}
fn default_backoff() -> u64 {
    300
}

pub struct Agent {
    records: Arc<Mutex<Records>>,
    cfg: Option<FlightLensConfig>,
    http: reqwest::Client,
}

enum Outcome {
    Retry(String),
    Final(String),
}

fn backoff(cfg: Option<&FlightLensConfig>, attempts: u32) -> u64 {
    let max = cfg.map_or(300, |c| c.max_backoff_s) * 1000;
    (5_000u64 << attempts.min(10)).min(max)
}

impl Agent {
    pub fn new(records: Arc<Mutex<Records>>, cfg: Option<FlightLensConfig>) -> Self {
        skywin_tls::install_default_provider();
        let http = reqwest::Client::builder().timeout(Duration::from_secs(60)).build().expect("http client");
        Self { records, cfg, http }
    }

    fn base(&self) -> Option<&str> {
        self.cfg.as_ref().map(|c| c.url.trim_end_matches('/'))
    }

    /// Work through everything that is due. Returns how many jobs changed state.
    pub async fn step(&self) -> usize {
        let now = skywin_proto::time::utc_ms();
        let jobs = match self.records.lock().unwrap().due_sync(now) {
            Ok(j) => j,
            Err(e) => {
                tracing::error!(error = %e, "sync queue unreadable");
                return 0;
            }
        };
        let mut changed = 0;
        for job in jobs {
            changed += match job.state {
                SyncState::Queued => self.upload(&job).await,
                SyncState::Analysing => self.poll(&job).await,
                _ => 0,
            };
        }
        changed
    }

    pub async fn run(self) {
        let every = Duration::from_secs(self.cfg.as_ref().map_or(30, |c| c.poll_s.max(1)));
        loop {
            self.step().await;
            tokio::time::sleep(every).await;
        }
    }

    async fn upload(&self, job: &SyncJob) -> usize {
        let records = &self.records;
        let result: Result<String, Outcome> = async {
            let base = self.base().ok_or_else(|| Outcome::Retry("FlightLens is not configured on this station".into()))?;
            let bytes = tokio::fs::read(&job.path).await.map_err(|e| Outcome::Final(format!("flight log missing: {e}")))?;
            let part = reqwest::multipart::Part::bytes(bytes).file_name(format!("{}.tlog", job.record_id));
            let form = reqwest::multipart::Form::new().part("file", part);
            let resp = self
                .http
                .post(format!("{base}/api/logs"))
                .multipart(form)
                .send()
                .await
                .map_err(|e| Outcome::Retry(format!("FlightLens not reachable: {e}")))?;
            let status = resp.status();
            let body: Value = resp.json().await.unwrap_or(Value::Null);
            let detail = body["detail"].as_str().unwrap_or("").to_string();
            match status.as_u16() {
                200..=299 => body["flight_id"].as_str().map(String::from).ok_or_else(|| Outcome::Retry("FlightLens answered without a flight id".into())),
                400 | 413 | 415 => Err(Outcome::Final(format!("FlightLens refused the log ({status}): {detail}"))),
                _ => Err(Outcome::Retry(format!("FlightLens busy or failing ({status}): {detail}"))),
            }
        }
        .await;
        match result {
            Ok(flight_id) => {
                // Best effort: label the flight with the aircraft name for FlightLens' fleet view.
                if let Some(base) = self.base() {
                    let _ = self
                        .http
                        .patch(format!("{base}/api/flights/{flight_id}"))
                        .json(&serde_json::json!({ "aircraft": job.aircraft_name }))
                        .send()
                        .await;
                }
                tracing::info!(record = %job.record_id, %flight_id, "flight log uploaded to FlightLens");
                let _ = records.lock().unwrap().sync_uploaded(&job.record_id, &flight_id);
                1
            }
            Err(Outcome::Retry(e)) => {
                let next = skywin_proto::time::utc_ms() + backoff(self.cfg.as_ref(), job.attempts);
                let _ = records.lock().unwrap().sync_retry(&job.record_id, &e, next);
                0
            }
            Err(Outcome::Final(e)) => {
                tracing::warn!(record = %job.record_id, error = %e, "flight log not accepted");
                let _ = records.lock().unwrap().sync_failed(&job.record_id, &e);
                1
            }
        }
    }

    async fn poll(&self, job: &SyncJob) -> usize {
        let (Some(base), Some(id)) = (self.base(), job.flightlens_id.as_deref()) else { return 0 };
        let Ok(resp) = self.http.get(format!("{base}/api/flights/{id}")).send().await else { return 0 };
        if resp.status().as_u16() == 404 {
            let _ = self.records.lock().unwrap().sync_failed(&job.record_id, "the flight was deleted in FlightLens");
            return 1;
        }
        let Ok(body) = resp.json::<Value>().await else { return 0 };
        let f = &body["flight"];
        match f["status"].as_str() {
            Some("done") => {
                let report = format!(
                    "{}/flights/{id}",
                    self.cfg.as_ref().and_then(|c| c.report_base.as_deref()).unwrap_or(base).trim_end_matches('/')
                );
                let _ = self.records.lock().unwrap().sync_done(
                    &job.record_id,
                    f["verdict"].as_str(),
                    f["score"].as_i64(),
                    f["n_problem"].as_i64(),
                    f["n_attention"].as_i64(),
                    &report,
                );
                tracing::info!(record = %job.record_id, verdict = ?f["verdict"].as_str(), "FlightLens verdict received");
                1
            }
            Some("failed") => {
                let e = format!("FlightLens could not analyse the log: {}", f["error"].as_str().unwrap_or("no reason given"));
                let _ = self.records.lock().unwrap().sync_failed(&job.record_id, &e);
                1
            }
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::{Multipart, Path as AxPath, State};
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use skywin_records::NewRecord;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[derive(Default)]
    struct Fake {
        uploads: AtomicU32,
        polls: AtomicU32,
        bytes: Mutex<Vec<u8>>,
        labels: Mutex<Vec<String>>,
    }

    async fn fake_flightlens() -> (String, Arc<Fake>) {
        let fake = Arc::new(Fake::default());
        let app = Router::new()
            .route(
                "/api/logs",
                post(|State(f): State<Arc<Fake>>, mut m: Multipart| async move {
                    while let Some(field) = m.next_field().await.unwrap() {
                        *f.bytes.lock().unwrap() = field.bytes().await.unwrap().to_vec();
                    }
                    f.uploads.fetch_add(1, Ordering::SeqCst);
                    (axum::http::StatusCode::ACCEPTED, Json(serde_json::json!({"flight_id": "f1", "job_id": "j1", "duplicate": false, "status": "queued"})))
                }),
            )
            .route(
                "/api/flights/{id}",
                get(|State(f): State<Arc<Fake>>, AxPath(id): AxPath<String>| async move {
                    let n = f.polls.fetch_add(1, Ordering::SeqCst);
                    let flight = if n == 0 {
                        serde_json::json!({"id": id, "status": "processing"})
                    } else {
                        serde_json::json!({"id": id, "status": "done", "verdict": "attention", "score": 81, "n_problem": 0, "n_attention": 2})
                    };
                    Json(serde_json::json!({"flight": flight}))
                })
                .patch(|State(f): State<Arc<Fake>>, Json(v): Json<Value>| async move {
                    f.labels.lock().unwrap().push(v["aircraft"].as_str().unwrap_or("").into());
                    Json(serde_json::json!({}))
                }),
            )
            .with_state(fake.clone());
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        (url, fake)
    }

    fn store_with_log() -> (Arc<Mutex<Records>>, std::path::PathBuf) {
        let r = Records::in_memory().unwrap();
        r.create(
            &NewRecord {
                id: "R1",
                aircraft: 1,
                aircraft_name: "SW-01",
                station: "s",
                procedure_id: "standard",
                procedure_name: "Standard",
                procedure_version: 2,
                mission: None,
                tlog: None,
                started_utc_ms: 0,
            },
            &[],
        )
        .unwrap();
        let p = std::env::temp_dir().join(format!("skywin-sync-{}.tlog", skywin_proto::time::utc_us()));
        std::fs::write(&p, b"tlog-bytes").unwrap();
        r.enqueue_log("R1", p.to_str().unwrap(), "sha", 10).unwrap();
        (Arc::new(Mutex::new(r)), p)
    }

    fn cfg(url: &str) -> FlightLensConfig {
        FlightLensConfig { url: url.into(), report_base: None, poll_s: 1, max_backoff_s: 300 }
    }

    #[tokio::test]
    async fn upload_poll_and_write_back() {
        let (url, fake) = fake_flightlens().await;
        let (records, _p) = store_with_log();
        let agent = Agent::new(records.clone(), Some(cfg(&url)));
        assert_eq!(agent.step().await, 1, "uploaded");
        assert_eq!(&*fake.bytes.lock().unwrap(), b"tlog-bytes");
        assert_eq!(fake.labels.lock().unwrap().as_slice(), ["SW-01"]);
        assert_eq!(agent.step().await, 0, "still processing");
        assert_eq!(agent.step().await, 1, "verdict");
        let log = records.lock().unwrap().log_sync("R1").unwrap().unwrap();
        assert_eq!((log.state, log.verdict.as_deref(), log.score), (SyncState::Done, Some("attention"), Some(81)));
        assert_eq!(log.report_url.unwrap(), format!("{url}/flights/f1"));
        assert_eq!(fake.uploads.load(Ordering::SeqCst), 1, "uploaded once");
    }

    #[tokio::test]
    async fn offline_then_back_loses_nothing() {
        let (records, _p) = store_with_log();
        // FlightLens down: the port stays bound for the whole test but never listens, so
        // connections are refused and no other test running in parallel can take it.
        let reserved = tokio::net::TcpSocket::new_v4().unwrap();
        reserved.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let port = reserved.local_addr().unwrap().port();
        let down = Agent::new(records.clone(), Some(cfg(&format!("http://127.0.0.1:{port}"))));
        assert_eq!(down.step().await, 0);
        let log = records.lock().unwrap().log_sync("R1").unwrap().unwrap();
        assert_eq!((log.state, log.attempts), (SyncState::Queued, 1));
        assert!(log.last_error.unwrap().contains("not reachable"));
        // Later the server is reachable (the retry time is reset here to skip the backoff wait).
        records.lock().unwrap().sync_retry("R1", "test", 0).unwrap();
        let (url, fake) = fake_flightlens().await;
        let up = Agent::new(records.clone(), Some(cfg(&url)));
        up.step().await;
        up.step().await;
        up.step().await;
        assert_eq!(fake.uploads.load(Ordering::SeqCst), 1);
        assert_eq!(records.lock().unwrap().log_sync("R1").unwrap().unwrap().state, SyncState::Done);
    }

    #[tokio::test]
    async fn not_configured_stays_queued_and_missing_file_fails() {
        let (records, p) = store_with_log();
        let none = Agent::new(records.clone(), None);
        none.step().await;
        let log = records.lock().unwrap().log_sync("R1").unwrap().unwrap();
        assert_eq!(log.state, SyncState::Queued);
        assert!(log.last_error.unwrap().contains("not configured"));
        std::fs::remove_file(p).unwrap();
        records.lock().unwrap().sync_retry("R1", "x", 0).unwrap();
        let (url, _fake) = fake_flightlens().await;
        Agent::new(records.clone(), Some(cfg(&url))).step().await;
        assert_eq!(records.lock().unwrap().log_sync("R1").unwrap().unwrap().state, SyncState::Failed);
    }

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff(None, 0), 5_000);
        assert_eq!(backoff(None, 3), 40_000);
        assert_eq!(backoff(None, 20), 300_000);
    }
}
