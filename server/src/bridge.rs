//! FlightLens bridge (plan section 10, step 3): the server sends each flight log it receives to
//! FlightLens's upload API and writes the verdict into the mission record. Stations read it back
//! (`GET /api/sync/analyses`), so their own fleet view sees the verdict too.
//!
//! A log a station has already sent to FlightLens itself (its analysis is "analysing", "done" or
//! "failed") is left alone; FlightLens would recognise it anyway. Network failures retry with
//! backoff forever; only FlightLens's final answers (refused file, analysis failed) end a job.

use crate::App;
use skywin_proto::api::{LogSync, SyncState};
use skywin_sync::flightlens::{FlightLens, Outcome, Poll};
use std::sync::Arc;
use std::time::Duration;

pub struct Bridge {
    app: Arc<App>,
    client: FlightLens,
    max_backoff_ms: u64,
    every: Duration,
}

impl Bridge {
    pub fn new(app: Arc<App>) -> Option<Self> {
        let cfg = app.cfg.flightlens.clone()?;
        let client = FlightLens::new(&cfg).map_err(|e| tracing::error!(error = %e, "FlightLens bridge off: client not usable")).ok()?;
        Some(Self { client, max_backoff_ms: cfg.max_backoff_s * 1000, every: Duration::from_secs(cfg.poll_s.max(1)), app })
    }

    fn backoff(&self, attempts: u32) -> u64 {
        (5_000u64 << attempts.min(10)).min(self.max_backoff_ms)
    }

    /// One pass over every due job. Returns how many jobs changed state.
    pub async fn step(&self) -> usize {
        let now = skywin_proto::time::utc_ms();
        let jobs = match self.app.db.bridge_due(now).await {
            Ok(j) => j,
            Err(e) => {
                tracing::error!(error = %e, "FlightLens bridge: database unavailable");
                return 0;
            }
        };
        let mut changed = 0;
        for job in jobs {
            let r = match &job.flightlens_id {
                None => self.upload(&job, now).await,
                Some(id) => self.poll(&job, id).await,
            };
            match r {
                Ok(n) => changed += n,
                Err(e) => tracing::error!(record = %job.record_id, error = %e, "FlightLens bridge: database unavailable"),
            }
        }
        changed
    }

    async fn upload(&self, job: &crate::db::BridgeJob, now: u64) -> crate::db::DbResult<usize> {
        let sent = async {
            let bytes = tokio::fs::read(&job.log_path).await.map_err(|e| Outcome::Final(format!("flight log missing on the server: {e}")))?;
            self.client.upload(bytes, &format!("{}.tlog", job.record_id), &job.aircraft_name).await
        }
        .await;
        match sent {
            Ok(id) => {
                tracing::info!(record = %job.record_id, flight = %id, "flight log sent to FlightLens");
                self.app.db.bridge_uploaded(&job.record_id, &id).await?;
                Ok(1)
            }
            Err(Outcome::Retry(e)) => {
                self.app.db.bridge_retry(&job.record_id, &e, now + self.backoff(job.attempts)).await?;
                Ok(0)
            }
            Err(Outcome::Final(e)) => {
                tracing::warn!(record = %job.record_id, error = %e, "FlightLens refused the flight log");
                self.app.db.set_analysis(&job.record_id, &self.analysis(job, SyncState::Failed, None, Some(e))).await?;
                Ok(1)
            }
        }
    }

    async fn poll(&self, job: &crate::db::BridgeJob, id: &str) -> crate::db::DbResult<usize> {
        match self.client.poll(id).await {
            Poll::Pending => Ok(0),
            Poll::Done(v) => {
                let mut a = self.analysis(job, SyncState::Done, Some(id), None);
                a.verdict = v.verdict;
                a.score = v.score;
                a.problems = v.problems;
                a.attentions = v.attentions;
                a.report_url = Some(v.report_url);
                tracing::info!(record = %job.record_id, verdict = ?a.verdict, "FlightLens verdict received");
                self.app.db.set_analysis(&job.record_id, &a).await?;
                Ok(1)
            }
            Poll::Failed(e) => {
                self.app.db.set_analysis(&job.record_id, &self.analysis(job, SyncState::Failed, Some(id), Some(e))).await?;
                Ok(1)
            }
        }
    }

    fn analysis(&self, job: &crate::db::BridgeJob, state: SyncState, id: Option<&str>, error: Option<String>) -> LogSync {
        LogSync {
            state,
            path: job.log_path.clone(),
            sha256: job.sha256.clone(),
            size_bytes: job.size_bytes,
            attempts: job.attempts + 1,
            last_error: error,
            flightlens_id: id.map(String::from),
            verdict: None,
            score: None,
            problems: None,
            attentions: None,
            report_url: None,
        }
    }

    pub async fn run(self) {
        loop {
            self.step().await;
            tokio::time::sleep(self.every).await;
        }
    }
}
