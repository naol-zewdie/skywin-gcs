//! Demo data for the operations pages: three field stations deliver flights, FlightLens verdicts
//! and maintenance through the real station sync agent, exactly as in the field.
//!
//!   cargo run -p skywin-server --example seed -- <database_url> <server_url>
//!
//! The server must be running (`skywin-server serve`) against the same database. Run it once
//! on an empty database; station keys are replaced each time. With SKYWIN_SEED_TLOG set to a
//! real telemetry log, flights without a verdict carry it, for the server's FlightLens bridge.

use serde_json::json;
use skywin_proto::api::MissionOutcome;
use skywin_recorder::{Actor, AuditLog};
use skywin_records::{NewRecord, Records};
use skywin_server::db::Db;
use skywin_sync::ops::{OpsAgent, OpsServerConfig};
use std::sync::{Arc, Mutex};

const H: u64 = 3_600_000;

struct Flight {
    aircraft: &'static str,
    days_ago: f64,
    hours: f64,
    battery: &'static str,
    verdict: Option<&'static str>,
    outcome: MissionOutcome,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    skywin_tls::install_default_provider();
    let mut args = std::env::args().skip(1);
    let db_url = args.next().expect("database url");
    let server = args.next().expect("server url");
    let db = Db::connect(&db_url).await?;
    let now = skywin_proto::time::utc_ms();
    let scratch = std::env::temp_dir().join(format!("skywin-seed-{now}"));
    let real_tlog = std::env::var_os("SKYWIN_SEED_TLOG").map(std::fs::read).transpose()?;

    let f = |aircraft, days_ago, hours, battery, verdict, outcome| Flight { aircraft, days_ago, hours, battery, verdict, outcome };
    use MissionOutcome::*;
    let mut sw01: Vec<Flight> = (0..12).map(|i| f("SW-01", 40.0 - 3.0 * i as f64, 2.2, ["B1", "B2"][i % 2], Some("healthy"), Completed)).collect();
    sw01.push(f("SW-01", 1.2, 1.4, "B1", Some("attention"), Completed));
    let stations: Vec<(&str, Vec<Flight>)> = vec![
        ("field-north", sw01),
        (
            "field-south",
            vec![
                f("SW-02", 9.0, 0.8, "B3", Some("healthy"), Completed),
                f("SW-02", 6.0, 1.1, "B3", Some("healthy"), Completed),
                f("SW-02", 2.0, 0.6, "B4", Some("problem"), Partial),
                f("SW-03", 5.0, 1.5, "B5", Some("healthy"), Completed),
                f("SW-03", 0.3, 0.9, "B5", None, Completed),
                f("SW-03", 0.1, 0.0, "B5", None, Aborted),
            ],
        ),
        ("hq-training", vec![f("SW-04", 3.0, 0.5, "B6", Some("insufficient_data"), Completed)]),
    ];

    for (name, flights) in &stations {
        let dir = scratch.join(name);
        std::fs::create_dir_all(&dir)?;
        let records = Records::open(&dir.join("records.db")).map_err(anyhow::Error::msg)?;
        let mut audit = AuditLog::open(&dir.join("audit.jsonl")).map_err(anyhow::Error::msg)?;
        let pilot = Actor { username: "pilot1".into(), roles: "pilot".into(), station: format!("{name}-pilot") };
        let chief = Actor { username: "chief".into(), roles: "commander".into(), station: format!("{name}-cmd") };
        audit.append("core_start", &chief, None, json!({"version": skywin_proto::CORE_VERSION})).map_err(anyhow::Error::msg)?;
        audit.append("login", &pilot, None, json!({"station": pilot.station})).map_err(anyhow::Error::msg)?;
        for (i, fl) in flights.iter().enumerate() {
            let id = format!("{name}-{:03}", i + 1);
            let start = now - (fl.days_ago * 24.0 * H as f64) as u64;
            records
                .create(
                    &NewRecord {
                        id: &id,
                        aircraft: 1,
                        aircraft_name: fl.aircraft,
                        station: name,
                        procedure_id: "standard",
                        procedure_name: "Standard flight",
                        procedure_version: 2,
                        mission: None,
                        tlog: None,
                        started_utc_ms: start - 10 * 60_000,
                    },
                    &[],
                )
                .map_err(anyhow::Error::msg)?;
            records.add_battery(&id, fl.battery).map_err(anyhow::Error::msg)?;
            if fl.hours > 0.0 {
                records.set_takeoff(&id, start).map_err(anyhow::Error::msg)?;
                records.set_landing(&id, start + (fl.hours * H as f64) as u64).map_err(anyhow::Error::msg)?;
            }
            let end = start + (fl.hours * H as f64) as u64 + 5 * 60_000;
            let reason = matches!(fl.outcome, Aborted | Partial).then_some("strong wind at the survey area");
            records.close(&id, fl.outcome, reason, "pilot1 (pilot) at pilot", end).map_err(anyhow::Error::msg)?;
            audit
                .append("command", &pilot, Some(1), json!({"request": "takeoff", "tier": 2, "result": "accepted", "detail": null}))
                .map_err(anyhow::Error::msg)?;
            if fl.hours > 0.0 {
                // Flights still waiting for a verdict get a real telemetry log when one is given
                // (SKYWIN_SEED_TLOG), so the server's FlightLens bridge has something to analyse.
                let bytes: Vec<u8> = match (&real_tlog, fl.verdict) {
                    (Some(real), None) => real.clone(),
                    _ => (0..(20_000 + i as u32 * 900)).flat_map(|x| x.to_le_bytes()).collect(),
                };
                let path = dir.join(format!("{id}.tlog"));
                std::fs::write(&path, &bytes)?;
                records
                    .enqueue_log(&id, &path.to_string_lossy(), &skywin_server::db::sha256_hex(&bytes), bytes.len() as u64)
                    .map_err(anyhow::Error::msg)?;
                if let Some(v) = fl.verdict {
                    let (score, problems, attn) = match v {
                        "healthy" => (92, 0, 0),
                        "attention" => (74, 0, 2),
                        "problem" => (41, 2, 1),
                        _ => (0, 0, 0),
                    };
                    records
                        .sync_done(&id, Some(v), Some(score), Some(problems), Some(attn), &format!("http://127.0.0.1:3001/flights/{id}"))
                        .map_err(anyhow::Error::msg)?;
                }
            }
        }
        audit
            .append("command", &pilot, Some(1), json!({"request": "arm", "tier": 2, "result": "no_authority", "detail": "another station holds command"}))
            .map_err(anyhow::Error::msg)?;
        if *name == "field-south" {
            audit
                .append("maintenance_status", &chief, None, json!({"aircraft": "SW-02", "in_maintenance": true, "note": "motor 3 vibration after last flight"}))
                .map_err(anyhow::Error::msg)?;
        }
        if *name == "field-north" {
            audit
                .append("maintenance_done", &chief, None, json!({"aircraft": "SW-01", "item": "propellers", "note": "new set fitted"}))
                .map_err(anyhow::Error::msg)?;
        }

        let key = db.add_station(name).await?;
        std::fs::write(dir.join("ops.key"), &key)?;
        let cfg = OpsServerConfig { url: server.clone(), key_file: dir.join("ops.key"), ca_file: None, poll_s: 1, max_backoff_s: 30 };
        let agent = OpsAgent::new(Arc::new(Mutex::new(records)), dir.join("audit.jsonl"), name, cfg, Arc::new(Mutex::new(None)))?;
        let sent = agent.step().await;
        println!("{name}: {sent} records delivered");
        if *name == "hq-training" {
            // An older station build, so the stations page has something to flag.
            reqwest::Client::new()
                .get(format!("{server}/api/sync/audit"))
                .bearer_auth(&key)
                .header("x-skywin-station", *name)
                .header("x-skywin-version", "0.0.9")
                .send()
                .await?;
        }
    }
    let _ = std::fs::remove_dir_all(&scratch);
    Ok(())
}
