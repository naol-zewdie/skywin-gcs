//! FlightLens bridge end to end, against a real PostgreSQL and a fake FlightLens: a station with
//! no FlightLens of its own delivers a flight log; the server sends it to FlightLens, stores the
//! verdict, and the station writes it back into its own record. Skipped without PostgreSQL.

use axum::extract::{Multipart, Path as AxPath, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use skywin_auth::{User, UserStore};
use skywin_proto::api::{MissionOutcome, Role, SyncState};
use skywin_records::{NewRecord, Records};
use skywin_server::bridge::Bridge;
use skywin_server::testing::TempPg;
use skywin_server::Config;
use skywin_sync::ops::{OpsAgent, OpsServerConfig};
use skywin_sync::FlightLensConfig;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Fake {
    uploads: AtomicU32,
    polls: AtomicU32,
    bytes: Mutex<Vec<u8>>,
    labels: Mutex<Vec<String>>,
}

async fn fake_flightlens(reject: bool) -> (String, Arc<Fake>) {
    let fake = Arc::new(Fake::default());
    let app = Router::new()
        .route(
            "/api/logs",
            post(move |State(f): State<Arc<Fake>>, mut m: Multipart| async move {
                while let Some(field) = m.next_field().await.unwrap() {
                    *f.bytes.lock().unwrap() = field.bytes().await.unwrap().to_vec();
                }
                f.uploads.fetch_add(1, Ordering::SeqCst);
                if reject {
                    return (axum::http::StatusCode::UNSUPPORTED_MEDIA_TYPE, Json(json!({"detail": "not a flight log"})));
                }
                (axum::http::StatusCode::ACCEPTED, Json(json!({"flight_id": "fl-7", "duplicate": false, "status": "queued"})))
            }),
        )
        .route(
            "/api/flights/{id}",
            get(|State(f): State<Arc<Fake>>, AxPath(id): AxPath<String>| async move {
                let flight = if f.polls.fetch_add(1, Ordering::SeqCst) == 0 {
                    json!({"id": id, "status": "processing"})
                } else {
                    json!({"id": id, "status": "done", "verdict": "problem", "score": 38, "n_problem": 2, "n_attention": 1})
                };
                Json(json!({ "flight": flight }))
            })
            .patch(|State(f): State<Arc<Fake>>, Json(v): Json<Value>| async move {
                f.labels.lock().unwrap().push(v["aircraft"].as_str().unwrap_or("").into());
                Json(json!({}))
            }),
        )
        .with_state(fake.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (url, fake)
}

const PW: &str = "ops-test-password";

fn users() -> UserStore {
    skywin_tls::install_default_provider();
    let _ = tracing_subscriber::fmt().with_test_writer().with_env_filter("warn").try_init();
    UserStore::in_memory(vec![User {
        username: "ops".into(),
        display_name: "Ops".into(),
        roles: vec![Role::Observer],
        password_hash: skywin_auth::hash_password(PW),
        disabled: false,
    }])
}

async fn server(pg: &TempPg, flightlens: &str) -> skywin_server::Server {
    let dir = pg.scratch();
    let cfg = Config {
        listen: "127.0.0.1:0".into(),
        tls: None,
        database_url: pg.url(),
        data_dir: dir.join("server"),
        users_file: dir.join("users.yaml"),
        maintenance_file: None,
        web_dir: None,
        live: Default::default(),
        // A long poll so the background bridge stays out of the way; the test drives step().
        flightlens: Some(FlightLensConfig { url: flightlens.into(), report_base: Some("https://flightlens.ops".into()), ca_file: None, poll_s: 3600, max_backoff_s: 300 }),
    };
    skywin_server::start(cfg, users()).await.unwrap()
}

/// A station with one closed record whose flight log waits for FlightLens (none configured here).
fn station(dir: &std::path::Path, name: &str, srv: &skywin_server::Server, key: &str) -> (Arc<Mutex<Records>>, OpsAgent) {
    std::fs::create_dir_all(dir).unwrap();
    let r = Records::open(&dir.join("records.db")).unwrap();
    let id = format!("{name}-R1");
    r.create(
        &NewRecord {
            id: &id,
            aircraft: 1,
            aircraft_name: "SW-09",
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
    r.set_takeoff(&id, 60_000).unwrap();
    r.set_landing(&id, 660_000).unwrap();
    r.close(&id, MissionOutcome::Completed, None, "p1", 700_000).unwrap();
    let log = dir.join("R1.tlog");
    std::fs::write(&log, b"a flight log").unwrap();
    r.enqueue_log(&id, &log.to_string_lossy(), &skywin_server::db::sha256_hex(b"a flight log"), 12).unwrap();
    let records = Arc::new(Mutex::new(r));
    skywin_recorder::AuditLog::open(&dir.join("audit.jsonl")).unwrap();
    std::fs::write(dir.join("ops.key"), key).unwrap();
    let cfg = OpsServerConfig { url: format!("http://{}", srv.addr), key_file: dir.join("ops.key"), ca_file: None, poll_s: 1, max_backoff_s: 300 };
    let agent = OpsAgent::new(records.clone(), dir.join("audit.jsonl"), name, cfg, Arc::new(Mutex::new(None))).unwrap();
    (records, agent)
}

async fn record(srv: &skywin_server::Server, id: &str) -> Value {
    let http = reqwest::Client::new();
    let base = format!("http://{}", srv.addr);
    let login: Value = http.post(format!("{base}/api/login")).json(&json!({"username": "ops", "password": PW})).send().await.unwrap().json().await.unwrap();
    let token = login["token"].as_str().unwrap();
    http.get(format!("{base}/api/records/{id}")).bearer_auth(token).send().await.unwrap().json().await.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_server_sends_logs_to_flightlens_and_the_station_learns_the_verdict() {
    let Some(pg) = TempPg::start("bridge") else { return };
    let (fl, fake) = fake_flightlens(false).await;
    let srv = server(&pg, &fl).await;
    let key = srv.app.db.add_station("field-1").await.unwrap();
    let (records, agent) = station(&pg.scratch().join("field-1"), "field-1", &srv, &key);
    let bridge = Bridge::new(srv.app.clone()).expect("flightlens configured");

    // Nothing to send before the log arrives.
    assert_eq!(bridge.step().await, 0);
    assert_eq!(agent.step().await, 1);
    assert_eq!(record(&srv, "field-1-R1").await["record"]["log"]["state"], "queued", "the station could not analyse it");

    // The server sends it (once), then gets the verdict on a later pass.
    assert_eq!(bridge.step().await, 1, "uploaded");
    assert_eq!(&*fake.bytes.lock().unwrap(), b"a flight log");
    assert_eq!(fake.labels.lock().unwrap().as_slice(), ["SW-09"]);
    assert_eq!(bridge.step().await, 0, "still analysing");
    assert_eq!(bridge.step().await, 1, "verdict");
    assert_eq!(bridge.step().await, 0, "nothing left");
    assert_eq!(fake.uploads.load(Ordering::SeqCst), 1);
    let log = &record(&srv, "field-1-R1").await["record"]["log"];
    assert_eq!((log["state"].as_str(), log["verdict"].as_str(), log["score"].as_i64()), (Some("done"), Some("problem"), Some(38)));
    assert_eq!(log["report_url"], "https://flightlens.ops/flights/fl-7");

    // The station's stale "queued" analysis cannot overwrite the verdict.
    let stale = records.lock().unwrap().log_sync("field-1-R1").unwrap().unwrap();
    assert_eq!(stale.state, SyncState::Queued);
    let r = reqwest::Client::new()
        .put(format!("http://{}/api/sync/records/field-1-R1/analysis", srv.addr))
        .bearer_auth(&key)
        .header("x-skywin-station", "field-1")
        .json(&stale)
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success());
    assert_eq!(record(&srv, "field-1-R1").await["record"]["log"]["verdict"], "problem", "kept");

    // The station reads the verdict back on its next pass, so its fleet view sees it too.
    agent.step().await;
    let here = records.lock().unwrap().log_sync("field-1-R1").unwrap().unwrap();
    assert_eq!((here.state, here.verdict.as_deref(), here.problems), (SyncState::Done, Some("problem"), Some(2)));
    let (fleet, _) = records.lock().unwrap().fleet(&[], &skywin_records::fleet::Rules::default(), &Default::default()).unwrap();
    assert_eq!(fleet[0].state, skywin_proto::api::FleetState::CheckRequired, "a problem verdict needs a check");
    // ...and sends its now-final analysis, which the server accepts.
    agent.step().await;
    assert_eq!(record(&srv, "field-1-R1").await["record"]["log"]["state"], "done");
    assert_eq!(fake.uploads.load(Ordering::SeqCst), 1, "never sent twice");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_log_flightlens_refuses_is_marked_failed_and_not_retried() {
    let Some(pg) = TempPg::start("bridge-refused") else { return };
    let (fl, fake) = fake_flightlens(true).await;
    let srv = server(&pg, &fl).await;
    let key = srv.app.db.add_station("field-2").await.unwrap();
    let (records, agent) = station(&pg.scratch().join("field-2"), "field-2", &srv, &key);
    let bridge = Bridge::new(srv.app.clone()).unwrap();
    agent.step().await;
    assert_eq!(bridge.step().await, 1);
    assert_eq!(bridge.step().await, 0, "final: not retried");
    assert_eq!(fake.uploads.load(Ordering::SeqCst), 1);
    let log = &record(&srv, "field-2-R1").await["record"]["log"];
    assert_eq!(log["state"], "failed");
    assert!(log["last_error"].as_str().unwrap().contains("not a flight log"), "{log}");
    agent.step().await;
    assert_eq!(records.lock().unwrap().log_sync("field-2-R1").unwrap().unwrap().state, SyncState::Failed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn flightlens_down_means_waiting_not_failing() {
    let Some(pg) = TempPg::start("bridge-down") else { return };
    let reserved = tokio::net::TcpSocket::new_v4().unwrap();
    reserved.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let srv = server(&pg, &format!("http://{}", reserved.local_addr().unwrap())).await;
    let key = srv.app.db.add_station("field-3").await.unwrap();
    let (_records, agent) = station(&pg.scratch().join("field-3"), "field-3", &srv, &key);
    let bridge = Bridge::new(srv.app.clone()).unwrap();
    agent.step().await;
    assert_eq!(bridge.step().await, 0);
    assert_eq!(bridge.step().await, 0, "waits for the backoff instead of hammering");
    assert_eq!(record(&srv, "field-3-R1").await["record"]["log"]["state"], "queued");
    let http = reqwest::Client::new();
    let base = format!("http://{}", srv.addr);
    let login: Value = http.post(format!("{base}/api/login")).json(&json!({"username": "ops", "password": PW})).send().await.unwrap().json().await.unwrap();
    let s: Value = http.get(format!("{base}/api/flightlens")).bearer_auth(login["token"].as_str().unwrap()).send().await.unwrap().json().await.unwrap();
    assert_eq!((s["configured"].as_bool(), s["waiting"].as_i64()), (Some(true), Some(1)));
    assert!(s["last_error"].as_str().unwrap().contains("not reachable"), "{s}");
}
