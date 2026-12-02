//! Sync agent (DP-02): flight logs reach FlightLens without anyone remembering to upload them.
//!
//! Closed records queue their flight log (SQLite, so a restart loses nothing). When FlightLens
//! is reachable the log is posted to its upload API (`POST /api/logs`), the aircraft label is
//! set, and the verdict is polled (`GET /api/flights/{id}`) and written back into the record.
//! Network failures retry with backoff, forever; only answers FlightLens gives as final
//! (unsupported file, analysis failed) mark a log failed.

pub mod flightlens;
pub mod ops;

use flightlens::{FlightLens, Outcome, Poll};
use serde::Deserialize;
use skywin_proto::api::SyncState;
use skywin_records::{Records, SyncJob};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Deserialize)]
pub struct FlightLensConfig {
    /// FlightLens server, e.g. http://ops-server:3001
    pub url: String,
    /// Base for report links shown to operators (defaults to `url`).
    #[serde(default)]
    pub report_base: Option<String>,
    /// For an https:// FlightLens: the certificate (or internal CA) its TLS certificate must
    /// chain to. Skywin trusts no built-in certificate authorities.
    #[serde(default)]
    pub ca_file: Option<PathBuf>,
    #[serde(default = "default_poll")]
    pub poll_s: u64,
    #[serde(default = "default_backoff")]
    pub max_backoff_s: u64,
}

impl FlightLensConfig {
    /// Checked at start-up, so a wrong URL or certificate stops the service instead of leaving
    /// every log waiting on a connection that can never succeed.
    pub fn validate(&self) -> anyhow::Result<()> {
        let url = self.url.trim_end_matches('/');
        let rest = if let Some(r) = url.strip_prefix("https://") {
            if self.ca_file.is_none() {
                anyhow::bail!("flightlens: an https:// url needs ca_file, the FlightLens certificate (or CA) to trust");
            }
            r
        } else if let Some(r) = url.strip_prefix("http://") {
            r
        } else {
            anyhow::bail!("flightlens: url must start with http:// or https://");
        };
        if rest.is_empty() {
            anyhow::bail!("flightlens: url has no host");
        }
        if let Some(ca) = &self.ca_file {
            skywin_tls::client_config(ca).map_err(|e| anyhow::anyhow!("flightlens: ca_file: {e}"))?;
        }
        Ok(())
    }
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
    client: Option<FlightLens>,
}

fn backoff(cfg: Option<&FlightLensConfig>, attempts: u32) -> u64 {
    let max = cfg.map_or(300, |c| c.max_backoff_s) * 1000;
    (5_000u64 << attempts.min(10)).min(max)
}

impl Agent {
    pub fn new(records: Arc<Mutex<Records>>, cfg: Option<FlightLensConfig>) -> Self {
        let client = cfg.as_ref().and_then(|c| {
            FlightLens::new(c).map_err(|e| tracing::error!(error = %e, "FlightLens client not usable; logs stay queued")).ok()
        });
        Self { records, cfg, client }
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
            // Without FlightLens here the log waits; the operations server may analyse it and
            // the ops agent then writes the verdict back.
            let client = self.client.as_ref().ok_or_else(|| Outcome::Retry("FlightLens is not configured on this station".into()))?;
            let bytes = tokio::fs::read(&job.path).await.map_err(|e| Outcome::Final(format!("flight log missing: {e}")))?;
            client.upload(bytes, &format!("{}.tlog", job.record_id), &job.aircraft_name).await
        }
        .await;
        match result {
            Ok(flight_id) => {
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
        let (Some(client), Some(id)) = (self.client.as_ref(), job.flightlens_id.as_deref()) else { return 0 };
        match client.poll(id).await {
            Poll::Pending => 0,
            Poll::Done(v) => {
                let _ = self.records.lock().unwrap().sync_done(&job.record_id, v.verdict.as_deref(), v.score, v.problems, v.attentions, &v.report_url);
                tracing::info!(record = %job.record_id, verdict = ?v.verdict, "FlightLens verdict received");
                1
            }
            Poll::Failed(e) => {
                let _ = self.records.lock().unwrap().sync_failed(&job.record_id, &e);
                1
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::{Multipart, Path as AxPath, State};
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::Value;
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
        fake_flightlens_on(None).await
    }

    /// The fake FlightLens, over HTTPS when given (certificate, key) files.
    async fn fake_flightlens_on(tls: Option<(std::path::PathBuf, std::path::PathBuf)>) -> (String, Arc<Fake>) {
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
        let addr = l.local_addr().unwrap();
        let url = match tls {
            Some((cert, key)) => {
                let tl = skywin_tls::TlsListener::new(l, skywin_tls::server_config(&cert, &key).unwrap()).unwrap();
                tokio::spawn(async move { axum::serve(tl, app).await.unwrap() });
                format!("https://localhost:{}", addr.port())
            }
            None => {
                tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
                format!("http://{addr}")
            }
        };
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
        FlightLensConfig { url: url.into(), report_base: None, ca_file: None, poll_s: 1, max_backoff_s: 300 }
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

    /// Writes a fresh self-signed certificate for localhost; returns (cert, key) paths.
    fn cert_files(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let (cert, key) = skywin_tls::self_signed(vec!["localhost".into()]).unwrap();
        let base = std::env::temp_dir().join(format!("skywin-sync-{tag}-{}", skywin_proto::time::utc_us()));
        let (c, k) = (base.with_extension("crt.pem"), base.with_extension("key.pem"));
        std::fs::write(&c, cert).unwrap();
        std::fs::write(&k, key).unwrap();
        (c, k)
    }

    #[tokio::test]
    async fn https_flightlens_trusts_only_the_given_certificate() {
        let (cert, key) = cert_files("fl");
        let (url, fake) = fake_flightlens_on(Some((cert.clone(), key))).await;
        // A different certificate: the handshake fails, so the log waits instead of failing.
        let (records, _p) = store_with_log();
        let (other, _) = cert_files("other");
        let wrong = Agent::new(records.clone(), Some(FlightLensConfig { ca_file: Some(other), ..cfg(&url) }));
        assert_eq!(wrong.step().await, 0);
        let log = records.lock().unwrap().log_sync("R1").unwrap().unwrap();
        assert_eq!(log.state, SyncState::Queued);
        assert!(log.last_error.unwrap().contains("not reachable"));
        assert_eq!(fake.uploads.load(Ordering::SeqCst), 0);
        // FlightLens's own certificate: upload, verdict, report link.
        records.lock().unwrap().sync_retry("R1", "test", 0).unwrap();
        let right = Agent::new(records.clone(), Some(FlightLensConfig { ca_file: Some(cert), ..cfg(&url) }));
        assert_eq!(right.step().await, 1, "uploaded over https");
        right.step().await;
        right.step().await;
        let log = records.lock().unwrap().log_sync("R1").unwrap().unwrap();
        assert_eq!(log.state, SyncState::Done);
        assert_eq!(log.report_url.unwrap(), format!("{url}/flights/f1"));
    }

    #[test]
    fn config_checks_url_and_certificate() {
        assert!(cfg("http://flightlens:3001").validate().is_ok());
        let e = cfg("https://flightlens:3001").validate().unwrap_err().to_string();
        assert!(e.contains("ca_file"), "{e}");
        assert!(cfg("ftp://flightlens").validate().is_err());
        assert!(cfg("http://").validate().is_err());
        let missing = FlightLensConfig { ca_file: Some("no-such-file.pem".into()), ..cfg("https://flightlens") };
        assert!(missing.validate().is_err());
        let (cert, _) = cert_files("ok");
        assert!(FlightLensConfig { ca_file: Some(cert), ..cfg("https://flightlens") }.validate().is_ok());
    }

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff(None, 0), 5_000);
        assert_eq!(backoff(None, 3), 40_000);
        assert_eq!(backoff(None, 20), 300_000);
    }
}
