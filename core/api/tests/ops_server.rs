//! The core with `ops_server` configured: its own audit log (logins, commands) reaches the
//! operations server, and every snapshot says how far delivery has got. Needs PostgreSQL
//! (tools/pgsql or SKYWIN_PG_BIN); skipped with a message otherwise.

mod common;
use common::*;
use serde_json::{json, Value};
use skywin_proto::api::LinkRole;
use skywin_server::testing::TempPg;
use skywin_sync::ops::OpsServerConfig;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_core_delivers_its_audit_log_and_reports_progress() {
    let Some(pg) = TempPg::start("core-ops") else { return };
    let scratch = pg.scratch();
    let srv = skywin_server::start(
        skywin_server::Config {
            listen: "127.0.0.1:0".into(),
            tls: None,
            database_url: pg.url(),
            data_dir: scratch.join("server"),
            users_file: scratch.join("users.yaml"),
            maintenance_file: None,
            web_dir: None,
            flightlens: None,
        },
        users(),
    )
    .await
    .unwrap();

    let mut cfg = config("core-ops", vec![("radio", LinkRole::Primary, free_udp_port())]);
    let key = srv.app.db.add_station(&cfg.station_name).await.unwrap();
    std::fs::write(cfg.data_dir.join("ops.key"), key).unwrap();
    cfg.ops_server = Some(OpsServerConfig {
        url: format!("http://{}", srv.addr),
        key_file: cfg.data_dir.join("ops.key"),
        ca_file: None,
        poll_s: 1,
        max_backoff_s: 30,
    });
    let station = cfg.station_name.clone();
    let core = skywin_core::start(cfg, users()).await.unwrap();

    // A sign-in and a refused command are audited on the station...
    let mut c = Client::login(core.addr, "pilot", "pilot-1").await;
    let r = c.command(json!({"kind": "hold"})).await;
    assert_ne!(outcome(&r), "accepted");
    let local = audit_lines(&core).len();
    assert!(local >= 3, "core_start, login, command: {local}");

    // ...and reach the server within a few sync passes (one per second here).
    let http = reqwest::Client::new();
    let login: Value = http
        .post(format!("http://{}/api/login", srv.addr))
        .json(&json!({"username": "cmdr", "password": PW}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = login["token"].as_str().unwrap().to_string();
    let mut kinds: Vec<String> = vec![];
    for _ in 0..30 {
        let audit: Value = http
            .get(format!("http://{}/api/audit/{station}", srv.addr))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        kinds = audit.as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap().to_string()).collect();
        if kinds.len() >= local {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    assert!(kinds.len() >= local, "server has {kinds:?}, station {local}");
    // The snapshot says so too.
    c.wait_for("snapshot reports delivery", 10, |c| {
        let o = &c.snapshot["ops_sync"];
        o["reachable"] == true && o["audit_behind"] == 0 && o["pending_records"] == 0 && o["last_error"].is_null()
    })
    .await;
    for k in ["core_start", "login", "command"] {
        assert!(kinds.iter().any(|x| x == k), "{k} missing from {kinds:?}");
    }
}

#[tokio::test]
async fn an_unencrypted_ops_server_elsewhere_stops_the_core_at_start() {
    let mut cfg = config("core-ops-plain", vec![("radio", LinkRole::Primary, free_udp_port())]);
    cfg.ops_server = Some(OpsServerConfig {
        url: "http://ops.skywin.local:8720".into(),
        key_file: "k".into(),
        ca_file: None,
        poll_s: 1,
        max_backoff_s: 30,
    });
    let e = skywin_core::start(cfg, users()).await.err().expect("must refuse").to_string();
    assert!(e.contains("must be https"), "{e}");
}
