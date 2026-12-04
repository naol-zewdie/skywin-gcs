//! Operations server end to end, against a real PostgreSQL (portable build in tools/pgsql, or
//! SKYWIN_PG_BIN): a station's real record store, audit log and sync agent deliver to the
//! server; retries change nothing; tampering, other stations and damaged logs are refused;
//! a station that was offline catches up.

use reqwest::StatusCode;
use serde_json::{json, Value};
use skywin_auth::{User, UserStore};
use skywin_proto::api::{MissionOutcome, OpsSyncStatus, Role};
use skywin_recorder::{Actor, AuditLog};
use skywin_records::{NewRecord, Records};
use skywin_server::testing::TempPg;
use skywin_server::Config;
use skywin_sync::ops::{OpsAgent, OpsServerConfig};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const PW: &str = "ops-test-password";

fn users() -> UserStore {
    skywin_tls::install_default_provider();
    let _ = tracing_subscriber::fmt().with_test_writer().with_env_filter("warn").try_init();
    UserStore::in_memory(vec![User {
        username: "ops".into(),
        display_name: "Ops Officer".into(),
        roles: vec![Role::Observer],
        password_hash: skywin_auth::hash_password(PW),
        disabled: false,
    }])
}

fn server_config(pg: &TempPg, listen: &str) -> Config {
    let dir = pg.scratch();
    Config {
        listen: listen.into(),
        tls: None,
        database_url: pg.url(),
        data_dir: dir.join("server"),
        users_file: dir.join("users.yaml"),
        maintenance_file: Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../config/maintenance.yaml")),
        web_dir: None,
        live: Default::default(),
        flightlens: None,
    }
}

/// A station with one closed record (with a queued flight log) and a few audit entries.
struct Station {
    dir: PathBuf,
    records: Arc<Mutex<Records>>,
    audit: AuditLog,
    log_bytes: Vec<u8>,
}

fn station(dir: &Path, name: &str) -> Station {
    std::fs::create_dir_all(dir).unwrap();
    let records = Records::open(&dir.join("records.db")).unwrap();
    records
        .create(
            &NewRecord {
                id: &format!("{name}-R1"),
                aircraft: 1,
                aircraft_name: "SW-01",
                station: name,
                procedure_id: "standard",
                procedure_name: "Standard flight",
                procedure_version: 2,
                mission: None,
                tlog: None,
                started_utc_ms: 1_000,
            },
            &[],
        )
        .unwrap();
    records.add_battery(&format!("{name}-R1"), "7").unwrap();
    records.set_takeoff(&format!("{name}-R1"), 60_000).unwrap();
    records.set_landing(&format!("{name}-R1"), 60_000 + 1_800_000).unwrap();
    records.close(&format!("{name}-R1"), MissionOutcome::Completed, None, "p1 (pilot) at pilot-1", 2_000_000).unwrap();
    let log_bytes: Vec<u8> = (0..50_000u32).flat_map(|i| i.to_le_bytes()).collect();
    let log_path = dir.join("R1.tlog");
    std::fs::write(&log_path, &log_bytes).unwrap();
    let sha = skywin_server::db::sha256_hex(&log_bytes);
    records.enqueue_log(&format!("{name}-R1"), &log_path.to_string_lossy(), &sha, log_bytes.len() as u64).unwrap();

    let mut audit = AuditLog::open(&dir.join("audit.jsonl")).unwrap();
    let who = Actor { username: "p1".into(), roles: "pilot".into(), station: "pilot-1".into() };
    for kind in ["login", "command", "command"] {
        audit.append(kind, &who, Some(1), json!({"n": kind})).unwrap();
    }
    Station { dir: dir.into(), records: Arc::new(Mutex::new(records)), audit, log_bytes }
}

fn agent(st: &Station, name: &str, url: &str, key: &str) -> (OpsAgent, Arc<Mutex<Option<OpsSyncStatus>>>) {
    let key_file = st.dir.join("ops.key");
    std::fs::write(&key_file, key).unwrap();
    let status = Arc::new(Mutex::new(None));
    let cfg = OpsServerConfig { url: url.into(), key_file, ca_file: None, poll_s: 1, max_backoff_s: 300 };
    let a = OpsAgent::new(st.records.clone(), st.dir.join("audit.jsonl"), name, cfg, status.clone()).unwrap();
    (a, status)
}

struct Ops {
    http: reqwest::Client,
    base: String,
    token: String,
}

impl Ops {
    async fn login(base: &str) -> Self {
        let http = reqwest::Client::new();
        let r: Value = http.post(format!("{base}/api/login")).json(&json!({"username": "ops", "password": PW})).send().await.unwrap().json().await.unwrap();
        Self { http, base: base.into(), token: r["token"].as_str().expect("token").into() }
    }
    async fn get(&self, path: &str) -> Value {
        let r = self.http.get(format!("{}{path}", self.base)).bearer_auth(&self.token).send().await.unwrap();
        assert!(r.status().is_success(), "{path}: {}", r.status());
        r.json().await.unwrap()
    }
}

fn status(s: &Arc<Mutex<Option<OpsSyncStatus>>>) -> OpsSyncStatus {
    s.lock().unwrap().clone().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn station_delivers_records_logs_and_audit() {
    let Some(pg) = TempPg::start("sync") else { return };
    let srv = skywin_server::start(server_config(&pg, "127.0.0.1:0"), users()).await.unwrap();
    let base = format!("http://{}", srv.addr);
    let key = srv.app.db.add_station("field-1").await.unwrap();
    let mut st = station(&pg.scratch().join("field-1"), "field-1");
    let (agent, s) = agent(&st, "field-1", &base, &key);

    // First pass: everything arrives.
    let n = agent.step().await;
    assert_eq!(n, 1, "{:?}", status(&s));
    let now = status(&s);
    assert_eq!((now.reachable, now.pending_records, now.audit_behind), (Some(true), 0, Some(0)), "{now:?}");
    assert!(now.last_ok_utc_ms.is_some() && now.last_error.is_none());

    let ops = Ops::login(&base).await;
    let list = ops.get("/api/records").await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["station"], "field-1");
    assert_eq!(list[0]["has_log"], true);
    let rec = ops.get("/api/records/field-1-R1").await;
    assert_eq!(rec["record"]["aircraft_name"], "SW-01");
    assert_eq!(rec["record"]["batteries"], json!(["7"]));
    assert_eq!(rec["log_file"]["size_bytes"], st.log_bytes.len());
    let log = ops.http.get(format!("{base}/api/records/field-1-R1/log")).bearer_auth(&ops.token).send().await.unwrap().bytes().await.unwrap();
    assert_eq!(log.as_ref(), st.log_bytes.as_slice(), "the log arrives byte for byte");
    let audit = ops.get("/api/audit/field-1").await;
    assert_eq!(audit.as_array().unwrap().len(), 3);
    let fleet = ops.get("/api/fleet").await;
    assert_eq!(fleet["aircraft"][0]["name"], "SW-01");
    assert_eq!(fleet["aircraft"][0]["flights"], 1);
    assert!((fleet["aircraft"][0]["hours"].as_f64().unwrap() - 0.5).abs() < 1e-6);
    assert_eq!(fleet["aircraft"][0]["state"], "ready");
    assert_eq!(fleet["aircraft"][0]["stations"], json!(["field-1"]));
    assert_eq!(fleet["batteries"][0]["cycles"], 1);

    // Retries change nothing; new audit entries and a late FlightLens verdict follow.
    assert_eq!(agent.step().await, 0);
    let who = Actor { username: "c1".into(), roles: "commander".into(), station: "cmd-1".into() };
    st.audit.append("authority", &who, Some(1), json!({"request": "take_over"})).unwrap();
    st.records.lock().unwrap().sync_done("field-1-R1", Some("ok"), Some(91), Some(0), Some(2), "http://fl/flights/9").unwrap();
    assert_eq!(agent.step().await, 1, "the new analysis is delivered");
    assert_eq!(ops.get("/api/audit/field-1").await.as_array().unwrap().len(), 4);
    let rec = ops.get("/api/records/field-1-R1").await;
    assert_eq!(rec["record"]["log"]["verdict"], "ok");
    assert_eq!(rec["record"]["log"]["score"], 91);
    assert_eq!(ops.get("/api/fleet").await["aircraft"][0]["last_verdict"], "ok");
    let stations = ops.get("/api/stations").await;
    assert_eq!((stations[0]["records"].as_i64(), stations[0]["audit_entries"].as_i64()), (Some(1), Some(4)));
    assert_eq!(stations[0]["version"], skywin_proto::CORE_VERSION, "stations report their version");

    // Maintenance recorded at the station reaches the fleet view through the audit log.
    st.audit.append("maintenance_status", &who, None, json!({"aircraft": "SW-01", "in_maintenance": true, "note": "motor 3 noisy"})).unwrap();
    st.audit.append("maintenance_done", &who, None, json!({"aircraft": "SW-01", "item": "motors", "note": null})).unwrap();
    agent.step().await;
    let a = &ops.get("/api/fleet").await["aircraft"][0];
    assert_eq!(a["state"], "in_maintenance");
    assert_eq!(a["reasons"][0], "In maintenance: motor 3 noisy");
    let motors = a["items"].as_array().unwrap().iter().find(|i| i["id"] == "motors").unwrap();
    assert!(motors["last_done_utc_ms"].is_u64() && motors["used"] == 0.0, "{motors}");
    st.audit.append("maintenance_status", &who, None, json!({"aircraft": "SW-01", "in_maintenance": false, "note": null})).unwrap();
    agent.step().await;
    assert_eq!(ops.get("/api/fleet").await["aircraft"][0]["state"], "ready", "back in service");

    // An unknown API path is a JSON 404, not a page.
    let r = ops.http.get(format!("{base}/api/nope")).bearer_auth(&ops.token).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);

    // Reading needs a sign-in.
    let r = reqwest::get(format!("{base}/api/records")).await.unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tampering_and_other_stations_are_refused() {
    let Some(pg) = TempPg::start("refuse") else { return };
    let srv = skywin_server::start(server_config(&pg, "127.0.0.1:0"), users()).await.unwrap();
    let base = format!("http://{}", srv.addr);
    let key1 = srv.app.db.add_station("field-1").await.unwrap();
    let key2 = srv.app.db.add_station("field-2").await.unwrap();
    let st = station(&pg.scratch().join("field-1"), "field-1");
    let (agent, _) = agent(&st, "field-1", &base, &key1);
    assert_eq!(agent.step().await, 1);
    let http = reqwest::Client::new();
    let sync = |m: reqwest::Method, path: &str, station: &str, key: &str| {
        http.request(m, format!("{base}{path}")).bearer_auth(key).header("x-skywin-station", station)
    };

    // Wrong key, or a valid key under another station's name.
    assert_eq!(sync(reqwest::Method::GET, "/api/sync/audit", "field-1", "nope").send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
    assert_eq!(sync(reqwest::Method::GET, "/api/sync/audit", "field-1", &key2).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);

    // Station 2 cannot write station 1's record, analysis or log.
    let mut rec = st.records.lock().unwrap().summary("field-1-R1").unwrap();
    let r = sync(reqwest::Method::PUT, "/api/sync/records/field-1-R1", "field-2", &key2).json(&rec).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let r = sync(reqwest::Method::PUT, "/api/sync/records/field-1-R1/log", "field-2", &key2)
        .header("x-sha256", skywin_server::db::sha256_hex(b"x"))
        .body("x")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    // A closed record never changes, even from its own station.
    rec.outcome = Some(MissionOutcome::Aborted);
    let r = sync(reqwest::Method::PUT, "/api/sync/records/field-1-R1", "field-1", &key1).json(&rec).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::CONFLICT);
    let ops = Ops::login(&base).await;
    assert_eq!(ops.get("/api/records/field-1-R1").await["record"]["outcome"], "completed");

    // A damaged log, and a different log for a record that already has one.
    let r = sync(reqwest::Method::PUT, "/api/sync/records/field-1-R1/log", "field-1", &key1)
        .header("x-sha256", "00".repeat(32))
        .body(st.log_bytes.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let other = b"another log".to_vec();
    let r = sync(reqwest::Method::PUT, "/api/sync/records/field-1-R1/log", "field-1", &key1)
        .header("x-sha256", skywin_server::db::sha256_hex(&other))
        .body(other)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CONFLICT);

    // An edited audit entry, and one that skips ahead, break the chain: nothing is stored.
    let mut entries = skywin_recorder::read_from(&st.dir.join("audit.jsonl"), 0, 10).unwrap();
    let mut next = entries[2].clone();
    next.seq = 3;
    next.prev_hash = entries[2].hash.clone();
    next.hash = next.compute_hash();
    let mut edited = next.clone();
    edited.detail = json!({"n": "something else"});
    let r = sync(reqwest::Method::POST, "/api/sync/audit", "field-1", &key1).json(&json!({"entries": [edited]})).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::CONFLICT);
    let mut gap = next.clone();
    gap.seq = 4;
    gap.hash = gap.compute_hash();
    let r = sync(reqwest::Method::POST, "/api/sync/audit", "field-1", &key1).json(&json!({"entries": [gap]})).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::CONFLICT);
    // Re-sending what the server already holds is fine (a retry after a lost answer).
    entries.truncate(3);
    let r = sync(reqwest::Method::POST, "/api/sync/audit", "field-1", &key1).json(&json!({"entries": entries})).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(ops.get("/api/audit/field-1").await.as_array().unwrap().len(), 3);
    // A rewritten entry the server already holds is refused.
    entries[1].detail = json!({"n": "rewritten"});
    entries[1].hash = entries[1].compute_hash();
    let r = sync(reqwest::Method::POST, "/api/sync/audit", "field-1", &key1).json(&json!({"entries": entries})).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::CONFLICT);

    // Replacing a station's key (lost laptop) locks the old key out.
    let new_key = srv.app.db.add_station("field-1").await.unwrap();
    assert_eq!(sync(reqwest::Method::GET, "/api/sync/audit", "field-1", &key1).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
    assert_eq!(sync(reqwest::Method::GET, "/api/sync/audit", "field-1", &new_key).send().await.unwrap().status(), StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_offline_station_catches_up() {
    let Some(pg) = TempPg::start("offline") else { return };
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let base = format!("http://127.0.0.1:{port}");
    let st = station(&pg.scratch().join("field-1"), "field-1");
    // The key is made before the server runs (as an admin would), against the same database.
    let key = skywin_server::db::Db::connect(&pg.url()).await.unwrap().add_station("field-1").await.unwrap();
    let (agent, s) = agent(&st, "field-1", &base, &key);

    // Server down: nothing delivered, nothing lost, the operator sees why.
    assert_eq!(agent.step().await, 0);
    let now = status(&s);
    assert_eq!((now.reachable, now.pending_records), (Some(false), 1), "{now:?}");
    assert!(now.last_error.unwrap().contains("not reachable"));

    // Server up: the next pass catches up.
    let srv = skywin_server::start(server_config(&pg, &format!("127.0.0.1:{port}")), users()).await.unwrap();
    assert_eq!(agent.step().await, 1);
    let now = status(&s);
    assert_eq!((now.reachable, now.pending_records, now.audit_behind), (Some(true), 0, Some(0)), "{now:?}");
    let ops = Ops::login(&format!("http://{}", srv.addr)).await;
    assert_eq!(ops.get("/api/records").await.as_array().unwrap().len(), 1);
    assert_eq!(ops.get("/api/audit/field-1").await.as_array().unwrap().len(), 3);
}

#[test]
fn the_server_refuses_to_listen_on_the_network_without_tls() {
    let cfg = Config {
        listen: "0.0.0.0:8720".into(),
        tls: None,
        database_url: "postgres://x@127.0.0.1/x".into(),
        data_dir: "d".into(),
        users_file: "u".into(),
        maintenance_file: None,
        web_dir: None,
        live: Default::default(),
        flightlens: None,
    };
    assert!(cfg.validate().unwrap_err().to_string().contains("needs tls"));
}
