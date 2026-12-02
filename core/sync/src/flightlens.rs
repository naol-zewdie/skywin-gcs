//! FlightLens upload API client, shared by the station's sync agent and the operations server's
//! bridge: `POST /api/logs` (multipart), `PATCH /api/flights/{id}` (aircraft label) and
//! `GET /api/flights/{id}` (status and verdict). FlightLens recognises a log it already has and
//! answers with the same flight id, so a station and the server sending one log is harmless.

use serde_json::{json, Value};
use std::time::Duration;

use crate::FlightLensConfig;

/// Why an upload did not happen.
pub enum Outcome {
    /// Network trouble or a busy server: try again later.
    Retry(String),
    /// FlightLens refused the log for good (unsupported or damaged file).
    Final(String),
}

/// The verdict FlightLens gave, as written into the mission record.
#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub verdict: Option<String>,
    pub score: Option<i64>,
    pub problems: Option<i64>,
    pub attentions: Option<i64>,
    pub report_url: String,
}

pub enum Poll {
    /// Still analysing, or FlightLens not reachable right now.
    Pending,
    Done(Verdict),
    /// FlightLens could not analyse the log, or the flight was deleted there.
    Failed(String),
}

/// FlightLens writes its verdicts as words ("healthy", "insufficient data"); records, rules and
/// the stations use identifiers ("insufficient_data").
pub fn verdict_word(v: &str) -> String {
    v.trim().to_ascii_lowercase().replace([' ', '-'], "_")
}

pub struct FlightLens {
    http: reqwest::Client,
    base: String,
    report_base: String,
}

impl FlightLens {
    pub fn new(cfg: &FlightLensConfig) -> anyhow::Result<Self> {
        skywin_tls::install_default_provider();
        let mut b = reqwest::Client::builder().timeout(Duration::from_secs(60));
        if let Some(ca) = &cfg.ca_file {
            b = b.use_preconfigured_tls(skywin_tls::client_config(ca)?);
        }
        let http = b.build()?;
        let base = cfg.url.trim_end_matches('/').to_string();
        let report_base = cfg.report_base.as_deref().unwrap_or(&base).trim_end_matches('/').to_string();
        Ok(Self { http, base, report_base })
    }

    /// Post a log and label the flight with the aircraft. Returns FlightLens' flight id.
    pub async fn upload(&self, bytes: Vec<u8>, file_name: &str, aircraft: &str) -> Result<String, Outcome> {
        let part = reqwest::multipart::Part::bytes(bytes).file_name(file_name.to_string());
        let form = reqwest::multipart::Form::new().part("file", part);
        let resp = self
            .http
            .post(format!("{}/api/logs", self.base))
            .multipart(form)
            .send()
            .await
            .map_err(|e| Outcome::Retry(format!("FlightLens not reachable: {e}")))?;
        let status = resp.status();
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        let detail = body["detail"].as_str().unwrap_or("").to_string();
        let id = match status.as_u16() {
            200..=299 => body["flight_id"].as_str().map(String::from).ok_or_else(|| Outcome::Retry("FlightLens answered without a flight id".into()))?,
            400 | 413 | 415 => return Err(Outcome::Final(format!("FlightLens refused the log ({status}): {detail}"))),
            _ => return Err(Outcome::Retry(format!("FlightLens busy or failing ({status}): {detail}"))),
        };
        // Best effort: the aircraft name for FlightLens' fleet view.
        let _ = self.http.patch(format!("{}/api/flights/{id}", self.base)).json(&json!({ "aircraft": aircraft })).send().await;
        Ok(id)
    }

    pub async fn poll(&self, flight_id: &str) -> Poll {
        let Ok(resp) = self.http.get(format!("{}/api/flights/{flight_id}", self.base)).send().await else { return Poll::Pending };
        if resp.status().as_u16() == 404 {
            return Poll::Failed("the flight was deleted in FlightLens".into());
        }
        let Ok(body) = resp.json::<Value>().await else { return Poll::Pending };
        let f = &body["flight"];
        match f["status"].as_str() {
            Some("done") => Poll::Done(Verdict {
                verdict: f["verdict"].as_str().map(verdict_word),
                score: f["score"].as_i64(),
                problems: f["n_problem"].as_i64(),
                attentions: f["n_attention"].as_i64(),
                report_url: format!("{}/flights/{flight_id}", self.report_base),
            }),
            Some("failed") => Poll::Failed(format!("FlightLens could not analyse the log: {}", f["error"].as_str().unwrap_or("no reason given"))),
            _ => Poll::Pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::verdict_word;

    #[test]
    fn verdicts_become_identifiers() {
        assert_eq!(verdict_word("insufficient data"), "insufficient_data");
        assert_eq!(verdict_word("Healthy"), "healthy");
        assert_eq!(verdict_word("problem"), "problem");
        assert_eq!(verdict_word("insufficient_data"), "insufficient_data");
    }
}
