//! Phase 3 end-to-end: what-next predictions against the simulator's actual failsafe behaviour
//! (UI-02), survey progress and photos (MD-02), flight logs to FlightLens with the verdict
//! written back, including after an offline period (DP-02), and fleet / maintenance (DP-03/04).

mod common;
use axum::extract::{Multipart, Path as AxPath, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use common::*;
use serde_json::{json, Value};
use skywin_proto::api::{FlightMode, LinkRole};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

async fn start(name: &str, tweak: impl FnOnce(&mut skywin_core::config::Config)) -> (skywin_core::Core, skywin_px4sim::SimHandle) {
    let port = free_udp_port();
    let mut cfg = config(name, vec![("radio", LinkRole::Primary, port)]);
    tweak(&mut cfg);
    let core = skywin_core::start(cfg, users()).await.unwrap();
    let sim = skywin_px4sim::spawn(skywin_px4sim::SimConfig { links: vec![format!("127.0.0.1:{port}")], ..Default::default() })
        .await
        .unwrap();
    (core, sim)
}

fn what(c: &Client, event: &str) -> Value {
    c.aircraft()["what_next"].as_array().into_iter().flatten().find(|w| w["event"] == event).cloned().unwrap_or(Value::Null)
}

async fn take_off(c: &mut Client, alt: f64) {
    assert_eq!(c.authority("claim").await["status"], "ok");
    assert_eq!(outcome(&c.confirmed(json!({"kind": "arm"}), None).await), "accepted");
    // The armed state arrives with the next heartbeat; take-off is only valid once it shows.
    c.wait_for("armed", 5, |c| c.aircraft()["armed"] == true).await;
    assert_eq!(outcome(&c.confirmed(json!({"kind": "takeoff", "altitude_m": alt}), None).await), "accepted");
    c.wait_for("climb", 30, |c| c.aircraft()["alt_rel_m"].as_f64().unwrap_or(0.0) > alt - 1.5).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_next_predicts_what_the_aircraft_then_does() {
    let (core, sim) = start("p3-whatnext", |_| {}).await;
    let mut c = Client::login(core.addr, "pilot", "pilot-1").await;
    c.wait_connected().await;
    // The core asks for the PX4 version and the failsafe parameters by itself.
    c.wait_for("parameters read", 15, |c| what(c, "link_loss")["known"] == true && what(c, "geofence")["known"] == true).await;
    assert_eq!(c.aircraft()["autopilot_version"], "1.14.3");
    assert!(what(&c, "link_loss")["text"].as_str().unwrap().starts_with("In flight, link loss would make PX4 after 10 s, "));
    assert!(what(&c, "link_loss")["source"].as_str().unwrap().contains("NAV_DLL_ACT=2"));

    take_off(&mut c, 15.0).await;
    // Still over home (within RTL_MIN_DIST): PX4 would descend and land, without climbing.
    let near = what(&c, "link_loss")["text"].as_str().unwrap().to_string();
    assert!(near.starts_with("Link lost now: after 10 s, descend and land at home"), "{near}");

    // Move the simulated aircraft 200 m north of home (the test stands in for flying there).
    sim.vehicle.lock().unwrap().n = 200.0;
    c.wait_for("away from home", 10, |c| c.aircraft()["distance_home_m"].as_f64().unwrap_or(0.0) > 150.0).await;
    let prediction = what(&c, "link_loss")["text"].as_str().unwrap().to_string();
    assert!(prediction.starts_with("Link lost now: after 10 s, return home at 30 m"), "{prediction}");
    let fence = what(&c, "geofence")["text"].as_str().unwrap().to_string();
    assert!(fence.contains("m to the boundary") && fence.contains("return home"), "{fence}");
    let battery = what(&c, "low_battery")["text"].as_str().unwrap().to_string();
    assert!(battery.starts_with("Return triggers at 12%"), "{battery}");

    // Cut the link: PX4 (here the simulator) must do what the panel said, when it said.
    let cut = Instant::now();
    sim.faults.lock().unwrap().link_down[0] = true;
    loop {
        let v = sim.vehicle.lock().unwrap().clone();
        if v.mode == FlightMode::Return {
            let t = cut.elapsed().as_secs_f32();
            assert!((9.5..12.5).contains(&t), "return after {t:.1} s, predicted 10 s");
            break;
        }
        assert!(cut.elapsed() < Duration::from_secs(15), "no return after the predicted 10 s");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // ...and climbs to the predicted 30 m on the way home.
    let end = Instant::now() + Duration::from_secs(15);
    while sim.vehicle.lock().unwrap().up < 29.0 {
        assert!(Instant::now() < end, "did not climb to the predicted return altitude");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    sim.faults.lock().unwrap().link_down[0] = false;
    c.wait_for("core sees the return", 10, |c| c.aircraft()["mode"] == "return").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn survey_progress_lines_and_photos() {
    let (core, _sim) = start("p3-survey", |_| {}).await;
    let mut c = Client::login(core.addr, "pilot", "pilot-1").await;
    c.wait_connected().await;
    let area = json!([[8.98070, 38.75790], [8.98070, 38.75840], [8.98110, 38.75840], [8.98110, 38.75790]]);
    let p = c
        .request(json!({"type": "plan_mission", "aircraft": 1, "request": {"template": "survey", "points": area,
            "params": {"altitude_m": 20, "line_spacing_m": 20, "speed_ms": 10, "trigger_distance_m": 10}}}))
        .await;
    assert_eq!(p["status"], "mission_planned", "{p}");
    let id = p["plan"]["id"].as_str().unwrap().to_string();
    assert_eq!(c.authority("claim").await["status"], "ok");
    let r = c.request(json!({"type": "upload_mission", "aircraft": 1, "mission_id": id})).await;
    let token = r["confirm"]["token"].as_str().unwrap().to_string();
    assert_eq!(c.request(json!({"type": "confirm", "token": token, "reason": null})).await["status"], "ok");
    assert_eq!(c.aircraft()["mission"]["swath_m"], 20.0);

    assert_eq!(outcome(&c.confirmed(json!({"kind": "arm"}), None).await), "accepted");
    assert_eq!(outcome(&c.confirmed(json!({"kind": "start_mission"}), None).await), "accepted");
    c.wait_for("progress", 30, |c| c.aircraft()["mission"]["progress"]["percent"].as_f64().unwrap_or(0.0) > 1.0).await;
    let prog = c.aircraft()["mission"]["progress"].clone();
    let total = prog["lines_total"].as_u64().unwrap();
    assert!(total >= 2, "{prog}");
    assert!(prog["photos_planned"].as_u64().unwrap() > 0);
    assert!(prog["eta_s"].as_f64().unwrap() > 0.0);
    c.wait_for("a line covered", 60, |c| c.aircraft()["mission"]["progress"]["lines_done"].as_u64().unwrap_or(0) >= 1).await;
    assert_eq!(c.aircraft()["mission"]["progress"]["lines_covered"][0], 0);
    c.wait_for("photos taken", 10, |c| c.aircraft()["camera_triggers"].as_u64().unwrap_or(0) >= 3).await;
    c.wait_for("all lines", 90, |c| c.aircraft()["mission"]["progress"]["lines_done"].as_u64().unwrap_or(0) == total).await;
    let photos = c.aircraft()["camera_triggers"].as_u64().unwrap();
    let planned = c.aircraft()["mission"]["progress"]["photos_planned"].as_u64().unwrap();
    // Photos on the lines plus the transits between them; within a few of the plan.
    assert!(photos + 2 >= planned && photos <= planned * 2, "photos {photos}, planned {planned}");
}

#[derive(Default)]
struct Fake {
    up: Mutex<bool>,
    uploads: Mutex<Vec<Vec<u8>>>,
    labels: Mutex<Vec<String>>,
}

async fn fake_flightlens(port: u16) -> Arc<Fake> {
    let fake = Arc::new(Fake::default());
    let app = Router::new()
        .route(
            "/api/logs",
            post(|State(f): State<Arc<Fake>>, mut m: Multipart| async move {
                let up = *f.up.lock().unwrap();
                if !up {
                    return (axum::http::StatusCode::SERVICE_UNAVAILABLE, Json(json!({"detail": "queue full"})));
                }
                while let Some(field) = m.next_field().await.unwrap() {
                    let bytes = field.bytes().await.unwrap().to_vec();
                    f.uploads.lock().unwrap().push(bytes);
                }
                (axum::http::StatusCode::ACCEPTED, Json(json!({"flight_id": "fl-1", "job_id": "j", "duplicate": false, "status": "queued"})))
            }),
        )
        .route(
            "/api/flights/{id}",
            get(|AxPath(id): AxPath<String>| async move {
                Json(json!({"flight": {"id": id, "status": "done", "verdict": "problem", "score": 41, "n_problem": 1, "n_attention": 0}}))
            })
            .patch(|State(f): State<Arc<Fake>>, Json(v): Json<Value>| async move {
                f.labels.lock().unwrap().push(v["aircraft"].as_str().unwrap_or("").into());
                Json(json!({}))
            }),
        )
        .with_state(fake.clone());
    let l = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    fake
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn flight_log_reaches_flightlens_and_fleet_counts_it() {
    // A short procedure for this test (procedures are data).
    let procs = tmp_dir("p3-procs");
    std::fs::write(
        procs.join("quick.yaml"),
        "id: quick\nname: Quick\nversion: 1\napplies_to: [survey, patrol, corridor]\noverride_role: commander\nphases:\n  - id: pre\n    name: Pre-flight\n    steps:\n      - {id: battery_id, type: value, role: pilot, text: Battery number, min: 1, max: 9999}\n",
    )
    .unwrap();
    let fl_port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let fake = fake_flightlens(fl_port).await; // starts "down" (answers 503)
    let (core, _sim) = start("p3-sync", |c| {
        c.procedures_dir = procs.clone();
        c.flightlens = Some(serde_yaml::from_str(&format!("url: http://127.0.0.1:{fl_port}\npoll_s: 1\nmax_backoff_s: 2")).unwrap());
    })
    .await;
    let mut lead = Client::login(core.addr, "lead", "lead-1").await;
    lead.wait_connected().await;
    let r = lead.request(json!({"type": "start_procedure", "aircraft": 1, "procedure": "quick", "mission_id": null})).await;
    assert_eq!(r["status"], "ok", "{r}");
    let r = lead.request(json!({"type": "complete_step", "aircraft": 1, "step": "battery_id", "value": 7})).await;
    assert_eq!(r["status"], "ok", "{r}");
    take_off(&mut lead, 8.0).await;
    assert_eq!(outcome(&lead.confirmed(json!({"kind": "land"}), None).await), "accepted");
    lead.wait_for("landed and disarmed", 40, |c| c.aircraft()["armed"] == false).await;
    let r = lead.request(json!({"type": "close_record", "aircraft": 1, "outcome": "completed", "reason": null})).await;
    let token = r["confirm"]["token"].as_str().unwrap().to_string();
    let r = lead.request(json!({"type": "confirm", "token": token, "reason": null})).await;
    assert!(r["detail"].as_str().unwrap().contains("queued for FlightLens"), "{r}");

    let list = lead.request(json!({"type": "list_records"})).await;
    let id = list["records"][0]["id"].as_str().unwrap().to_string();
    // FlightLens is "down": the log waits in the queue.
    tokio::time::sleep(Duration::from_secs(2)).await;
    let rec = lead.request(json!({"type": "get_record", "record_id": id})).await["record"].clone();
    assert_eq!(rec["log"]["state"], "queued", "{}", rec["log"]);
    assert!(rec["log"]["last_error"].as_str().unwrap().contains("503"), "{}", rec["log"]);
    assert_eq!(rec["batteries"], json!(["7"]));

    // FlightLens comes back: the log is uploaded, analysed and the verdict written back.
    *fake.up.lock().unwrap() = true;
    let end = Instant::now() + Duration::from_secs(20);
    let rec = loop {
        let rec = lead.request(json!({"type": "get_record", "record_id": id})).await["record"].clone();
        if rec["log"]["state"] == "done" {
            break rec;
        }
        assert!(Instant::now() < end, "never synced: {}", rec["log"]);
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    assert_eq!(rec["log"]["verdict"], "problem");
    assert_eq!(rec["log"]["score"], 41);
    assert!(rec["log"]["report_url"].as_str().unwrap().ends_with("/flights/fl-1"));
    assert_eq!(fake.labels.lock().unwrap().as_slice(), ["SW-01"]);
    // The uploaded file is a tlog of this flight: 8-byte timestamp then a MAVLink 2 frame.
    let bytes = fake.uploads.lock().unwrap()[0].clone();
    assert!(bytes.len() > 1000 && bytes[8] == 0xFD, "{} bytes", bytes.len());
    assert_eq!(rec["log"]["size_bytes"], bytes.len());

    // Fleet: one flight, battery 7 one cycle, and the problem verdict requires a check.
    let fleet = lead.request(json!({"type": "get_fleet"})).await;
    let sw1 = fleet["aircraft"].as_array().unwrap().iter().find(|a| a["name"] == "SW-01").unwrap().clone();
    assert_eq!(sw1["flights"], 1);
    assert!(sw1["hours"].as_f64().unwrap() > 0.0);
    assert_eq!(sw1["state"], "check_required");
    assert_eq!(sw1["last_verdict"], "problem");
    let b7 = fleet["batteries"].as_array().unwrap().iter().find(|b| b["id"] == "7").unwrap().clone();
    assert_eq!(b7["cycles"], 1);

    // Maintenance: pilots cannot change it; a commander takes the aircraft out of service.
    let mut pilot = Client::login(core.addr, "pilot", "pilot-1").await;
    let r = pilot.request(json!({"type": "set_in_maintenance", "aircraft": "SW-01", "in_maintenance": true, "note": "x"})).await;
    assert_eq!(r["code"], "not_permitted");
    let r = lead.request(json!({"type": "set_in_maintenance", "aircraft": "SW-01", "in_maintenance": true, "note": null})).await;
    assert_eq!(r["code"], "reason_required");
    let r = lead.request(json!({"type": "set_in_maintenance", "aircraft": "SW-01", "in_maintenance": true, "note": "check motor 3"})).await;
    let sw1 = r["aircraft"].as_array().unwrap().iter().find(|a| a["name"] == "SW-01").unwrap().clone();
    assert_eq!(sw1["state"], "in_maintenance");
    let r = lead.request(json!({"type": "maintenance_done", "aircraft": "SW-01", "item": "airframe_inspection", "note": "ok"})).await;
    assert_eq!(r["status"], "fleet");
    let audit = audit_lines(&core);
    assert!(audit.iter().any(|e| e["kind"] == "maintenance_status"));
    assert!(audit.iter().any(|e| e["kind"] == "maintenance_done"));
}

/// DP-03/04 over 20 flights through the simulator: flights, hours and battery cycles counted
/// from the records, an hours item coming due and reset by "mark done", and batteries reaching
/// their cycle limit. The limits are scaled down so 20 short hops reach them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn twenty_flights_count_hours_cycles_and_maintenance() {
    const FLIGHTS: usize = 20;
    let dir = tmp_dir("p3-fleet20");
    std::fs::write(
        dir.join("quick.yaml"),
        "id: quick\nname: Quick\nversion: 1\napplies_to: [survey, patrol, corridor]\noverride_role: commander\nphases:\n  - id: pre\n    name: Pre-flight\n    steps:\n      - {id: battery_id, type: value, role: pilot, text: Battery number, min: 1, max: 9999}\n",
    )
    .unwrap();
    // 0.005 h is 18 s: each 3 m hop records about 3 s from take-off to landing, so it is due
    // within the first 10 hops and again by the end. Two batteries, alternated,
    // reach 10 cycles.
    let rules = tmp_dir("p3-fleet20-rules").join("maintenance.yaml");
    std::fs::write(
        &rules,
        "aircraft:\n  - {id: airframe_inspection, text: Airframe inspection, every_hours: 0.005}\n  - {id: motors, text: Motor inspection, every_hours: 50}\nbatteries:\n  max_cycles: 10\ncheck_on_verdicts: [problem]\n",
    )
    .unwrap();
    let procs = dir.clone();
    let (core, _sim) = start("p3-fleet20", |c| {
        c.procedures_dir = procs;
        c.maintenance_file = rules;
    })
    .await;
    let mut lead = Client::login(core.addr, "lead", "lead-1").await;
    lead.wait_connected().await;
    assert_eq!(lead.authority("claim").await["status"], "ok");

    let sw1 = |fleet: &Value| fleet["aircraft"].as_array().unwrap().iter().find(|a| a["name"] == "SW-01").unwrap().clone();
    let item = |a: &Value, id: &str| a["items"].as_array().unwrap().iter().find(|i| i["id"] == id).unwrap().clone();
    let mut done_after: Option<(usize, f64)> = None;
    for n in 1..=FLIGHTS {
        let battery = if n % 2 == 1 { 1 } else { 2 };
        let r = lead.request(json!({"type": "start_procedure", "aircraft": 1, "procedure": "quick", "mission_id": null})).await;
        assert_eq!(r["status"], "ok", "flight {n}: {r}");
        let r = lead.request(json!({"type": "complete_step", "aircraft": 1, "step": "battery_id", "value": battery})).await;
        assert_eq!(r["status"], "ok", "flight {n}: {r}");
        assert_eq!(outcome(&lead.confirmed(json!({"kind": "arm"}), None).await), "accepted", "flight {n}");
        lead.wait_for("armed", 5, |c| c.aircraft()["armed"] == true).await;
        assert_eq!(outcome(&lead.confirmed(json!({"kind": "takeoff", "altitude_m": 3.0}), None).await), "accepted", "flight {n}");
        lead.wait_for("climb", 30, |c| c.aircraft()["alt_rel_m"].as_f64().unwrap_or(0.0) > 2.0).await;
        assert_eq!(outcome(&lead.confirmed(json!({"kind": "land"}), None).await), "accepted", "flight {n}");
        lead.wait_for("landed and disarmed", 40, |c| c.aircraft()["armed"] == false).await;
        let r = lead.request(json!({"type": "close_record", "aircraft": 1, "outcome": "completed", "reason": null})).await;
        let token = r["confirm"]["token"].as_str().unwrap_or_else(|| panic!("flight {n}: {r}")).to_string();
        let r = lead.request(json!({"type": "confirm", "token": token, "reason": null})).await;
        assert_eq!(r["status"], "ok", "flight {n}: {r}");

        let fleet = lead.request(json!({"type": "get_fleet"})).await;
        let a = sw1(&fleet);
        assert_eq!(a["flights"], n, "flight {n}");
        let airframe = item(&a, "airframe_inspection");
        if done_after.is_none() && airframe["due"] == false {
            assert_eq!(a["state"], "ready", "flight {n}: {a}");
        }
        // Once the inspection is due, maintenance marks it done.
        if done_after.is_none() && airframe["due"] == true {
            assert!(n <= FLIGHTS / 2, "due only after flight {n}: {airframe}");
            assert_eq!(a["state"], "check_required", "flight {n}: {a}");
            assert!(a["reasons"][0].as_str().unwrap().starts_with("Airframe inspection due"), "{a}");
            let r = lead.request(json!({"type": "maintenance_done", "aircraft": "SW-01", "item": "airframe_inspection", "note": "ok"})).await;
            assert_eq!(r["status"], "fleet", "{r}");
            let a = sw1(&r);
            assert_eq!(item(&a, "airframe_inspection")["used"], 0.0, "{a}");
            assert_eq!(a["state"], "ready", "{a}");
            done_after = Some((n, a["hours"].as_f64().unwrap()));
        }
    }
    let (marked, hours_then) = done_after.expect("the inspection was marked done");

    // Hours are the sum of take-off to landing over the 20 records.
    let list = lead.request(json!({"type": "list_records"})).await;
    let ids: Vec<String> = list["records"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(ids.len(), FLIGHTS);
    let mut total_ms = 0u64;
    let mut after_ms = 0u64;
    let mut takeoffs = Vec::new();
    for id in &ids {
        let rec = lead.request(json!({"type": "get_record", "record_id": id})).await["record"].clone();
        let (t, l) = (rec["takeoff_utc_ms"].as_u64().unwrap(), rec["landing_utc_ms"].as_u64().unwrap());
        assert!(l > t, "{id}: landing after take-off");
        total_ms += l - t;
        takeoffs.push((t, l - t));
    }
    takeoffs.sort();
    for (_, d) in &takeoffs[marked..] {
        after_ms += d;
    }
    let fleet = lead.request(json!({"type": "get_fleet"})).await;
    let a = sw1(&fleet);
    assert_eq!(a["flights"], FLIGHTS);
    let hours = a["hours"].as_f64().unwrap();
    assert!((hours - total_ms as f64 / 3.6e6).abs() < 1e-5, "{hours} h vs {total_ms} ms");
    assert!(hours > hours_then);
    // The inspection counts only the flights since it was marked done; motors count them all.
    let airframe = item(&a, "airframe_inspection");
    assert!((airframe["used"].as_f64().unwrap() - after_ms as f64 / 3.6e6).abs() < 1e-5, "{airframe}");
    assert!((item(&a, "motors")["used"].as_f64().unwrap() - hours).abs() < 1e-5);
    assert_eq!((airframe["due"].as_bool(), a["state"].as_str()), (Some(true), Some("check_required")), "{a}");
    // Ten cycles each: both batteries at their limit.
    for id in ["1", "2"] {
        let b = fleet["batteries"].as_array().unwrap().iter().find(|b| b["id"] == id).unwrap().clone();
        assert_eq!((b["cycles"].as_u64(), b["max_cycles"].as_u64(), b["due"].as_bool()), (Some(10), Some(10), Some(true)), "{b}");
    }
    let audit = audit_lines(&core);
    assert_eq!(audit.iter().filter(|e| e["kind"] == "maintenance_done").count(), 1);
}
