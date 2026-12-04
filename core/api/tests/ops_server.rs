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
            live: Default::default(),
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

/// Remote viewing (MO-03, VI-05): the station streams its snapshot and, while someone at the
/// operations centre watches, its payload video; the server relays both without any route
/// from the viewer to the station.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_server_relays_live_telemetry_and_video() {
    use std::time::Duration;
    let Some(pg) = TempPg::start("core-live") else { return };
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
            live: skywin_server::live::LiveConfig { webrtc_ips: vec!["127.0.0.1".parse().unwrap()], udp_ports: None },
            flightlens: None,
        },
        users(),
    )
    .await
    .unwrap();

    let (link, vport) = (free_udp_port(), free_udp_port());
    let mut cfg = config("core-live", vec![("radio", LinkRole::Primary, link)]);
    let key = srv.app.db.add_station(&cfg.station_name).await.unwrap();
    std::fs::write(cfg.data_dir.join("ops.key"), &key).unwrap();
    cfg.ops_server = Some(OpsServerConfig {
        url: format!("http://{}", srv.addr),
        key_file: cfg.data_dir.join("ops.key"),
        ca_file: None,
        poll_s: 1,
        max_backoff_s: 30,
    });
    cfg.video = vec![skywin_core::video::VideoConfig {
        listen: format!("127.0.0.1:{vport}"),
        aircraft: 1,
        hfov_deg: 48.0,
        vfov_deg: 27.0,
        record: false,
        terrain: None,
        webrtc_ips: vec![],
    }];
    let station = cfg.station_name.clone();
    let _core = skywin_core::start(cfg, users()).await.unwrap_or_else(|e| panic!("core did not start: {e:#}"));
    let _sim = skywin_px4sim::spawn(skywin_px4sim::SimConfig {
        links: vec![format!("127.0.0.1:{link}")],
        video: Some(skywin_px4sim::video::SimVideo { target: format!("127.0.0.1:{vport}"), ..Default::default() }),
        ..Default::default()
    })
    .await
    .unwrap();

    let http = reqwest::Client::new();
    let base = format!("http://{}", srv.addr);
    assert_eq!(http.get(format!("{base}/api/live")).send().await.unwrap().status(), 401);
    let login: Value = http.post(format!("{base}/api/login")).json(&json!({"username": "obs", "password": PW})).send().await.unwrap().json().await.unwrap();
    let token = login["token"].as_str().unwrap().to_string();
    let live = || async {
        let v: Value = http.get(format!("{base}/api/live")).bearer_auth(&token).send().await.unwrap().json().await.unwrap();
        v["stations"].as_array().unwrap().iter().find(|s| s["station"] == station.as_str()).cloned()
    };
    let wanted = || async {
        let v: Value = http
            .get(format!("{base}/api/sync/live/wanted"))
            .bearer_auth(&key)
            .header("x-skywin-station", station.as_str())
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        v["video"].clone()
    };

    // The station's snapshot arrives with the aircraft and its video state.
    let mut seen = None;
    for _ in 0..40 {
        if let Some(s) = live().await {
            let a = &s["snapshot"]["aircraft"][0];
            if s["connected"] == true && a["connected"] == true && a["video"]["frames"].as_u64().unwrap_or(0) > 5 {
                seen = Some(s);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let s = seen.expect("the station's live snapshot reaches the server");
    assert!(s["age_ms"].as_u64().unwrap() < 5000, "{s}");
    // Nobody watches: the station sends no video.
    assert_eq!(wanted().await, json!([]));

    let offer = |st: String, ac: u8, sdp: String| {
        let (http, base, token) = (http.clone(), base.clone(), token.clone());
        async move { http.post(format!("{base}/api/live/{st}/{ac}/video")).bearer_auth(&token).json(&json!({"sdp": sdp})).send().await.unwrap() }
    };
    assert_eq!(offer("nowhere".into(), 1, "v=0".into()).await.status(), 404);
    assert_eq!(offer(station.clone(), 1, "not sdp".into()).await.status(), 400);

    // A remote viewer: the station starts sending, the server forwards from a key frame.
    let (mut viewer, sdp, pending) = viewer::Viewer::offer().await;
    let r = offer(station.clone(), 1, sdp).await;
    assert_eq!(r.status(), 200);
    let answer: Value = r.json().await.unwrap();
    viewer.accept(pending, answer["sdp"].as_str().unwrap());
    assert_eq!(wanted().await, json!([1]));
    viewer.collect(30, Duration::from_secs(20)).await;
    assert!(viewer.connected, "ICE and DTLS completed");
    assert!(viewer.frames.len() >= 30, "received {} frames", viewer.frames.len());
    let types = |f: &Vec<u8>| skywin_core::webrtc::split_nals(f).iter().map(|n| n[0] & 0x1f).collect::<Vec<u8>>();
    let first = types(&viewer.frames[0]);
    assert!(first.contains(&7) && first.contains(&8) && first.contains(&5), "first frame NAL types {first:?}");
    let s = live().await.unwrap();
    assert_eq!(s["relay"]["1"]["viewers"], 1, "{s}");

    // The viewer leaves: the server stops asking for video.
    viewer.rtc.disconnect();
    drop(viewer);
    let mut idle = false;
    for _ in 0..60 {
        if wanted().await == json!([]) {
            idle = true;
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert!(idle, "video still wanted after the viewer left");
}
