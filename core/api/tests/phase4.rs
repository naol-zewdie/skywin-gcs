//! Phase 4 end-to-end: command authority request and handover between stations (MO-02),
//! separate camera/gimbal authority and payload commands, points of interest shared by every
//! station, and rate-limited snapshots for remote viewers (MO-03).

mod common;
use common::*;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

async fn authority(c: &mut Client, action: Value) -> Value {
    c.request(json!({"type": "authority", "aircraft": 1, "action": action})).await
}

/// Request + confirm an authority action (tier 2), return the final reply.
async fn confirmed_authority(c: &mut Client, action: Value) -> Value {
    let r = authority(c, action).await;
    assert_eq!(r["status"], "confirm_required", "{r}");
    assert_eq!(r["confirm"]["tier"], 2);
    let token = r["confirm"]["token"].as_str().unwrap().to_string();
    c.request(json!({"type": "confirm", "token": token, "reason": null})).await
}

fn holder(c: &Client) -> String {
    c.aircraft()["authority"]["station"].as_str().unwrap_or("").to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn request_and_handover_in_flight() {
    let (core, _sim) = single_link().await;
    let mut p1 = Client::login(core.addr, "pilot", "pilot-1").await;
    let mut p2 = Client::login(core.addr, "pilot2", "pilot-2").await;
    p1.wait_connected().await;
    assert_eq!(authority(&mut p1, json!({"kind": "claim"})).await["status"], "ok");
    assert_eq!(outcome(&p1.confirmed(json!({"kind": "arm"}), None).await), "accepted");
    p1.wait_for("armed", 5, |c| c.aircraft()["armed"] == true).await;
    assert_eq!(outcome(&p1.confirmed(json!({"kind": "takeoff", "altitude_m": 10}), None).await), "accepted");
    p1.wait_for("airborne", 20, |c| c.aircraft()["alt_rel_m"].as_f64().unwrap_or(0.0) > 8.0).await;

    // Pilot 2 asks; pilot 1 is told and the snapshot shows the pending request.
    let r = confirmed_authority(&mut p2, json!({"kind": "request"})).await;
    assert_eq!(r["status"], "ok", "{r}");
    p1.wait_for("request notice", 5, |c| c.notices.iter().any(|n| n.contains("asks for command authority"))).await;
    p1.wait_for("pending request", 3, |c| c.aircraft()["authority"]["transfer"]["kind"] == "request").await;
    // Only the holder can accept a request.
    let r = authority(&mut p2, json!({"kind": "accept"})).await;
    let token = r["confirm"]["token"].as_str().unwrap().to_string();
    assert_eq!(p2.request(json!({"type": "confirm", "token": token, "reason": null})).await["code"], "authority");
    // Pilot 1 accepts, in the air.
    let r = confirmed_authority(&mut p1, json!({"kind": "accept"})).await;
    assert_eq!(r["status"], "ok", "{r}");
    p2.wait_for("pilot-2 holds", 3, |c| holder(c) == "pilot-2").await;
    p2.wait_for("told", 5, |c| c.notices.iter().any(|n| n.contains("moved from pilot-1"))).await;
    assert_eq!(outcome(&p1.command(json!({"kind": "hold"})).await), "no_authority");
    assert_eq!(outcome(&p2.confirmed(json!({"kind": "hold"}), None).await), "accepted");

    // Handover back: pilot 2 offers to pilot-1 by station name; pilot-1 accepts.
    let r = confirmed_authority(&mut p2, json!({"kind": "offer", "to_station": "pilot-1"})).await;
    assert_eq!(r["status"], "ok", "{r}");
    p1.wait_for("offer notice", 5, |c| c.notices.iter().any(|n| n.contains("offers you command authority"))).await;
    let r = confirmed_authority(&mut p1, json!({"kind": "accept"})).await;
    assert_eq!(r["status"], "ok", "{r}");
    p1.wait_for("pilot-1 holds", 3, |c| holder(c) == "pilot-1").await;

    // A declined request changes nothing and the requester hears about it.
    confirmed_authority(&mut p2, json!({"kind": "request"})).await;
    assert_eq!(authority(&mut p1, json!({"kind": "decline"})).await["status"], "ok", "decline is tier 1");
    p2.wait_for("declined notice", 5, |c| c.notices.iter().any(|n| n.contains("declined"))).await;
    p1.wait_for("no transfer", 3, |c| c.aircraft()["authority"]["transfer"].is_null()).await;
    assert_eq!(holder(&p1), "pilot-1");

    // Every transfer is audited; the chain verifies.
    let audit = audit_lines(&core);
    let actions: Vec<String> = audit
        .iter()
        .filter(|e| e["kind"] == "authority")
        .map(|e| format!("{}:{}", e["detail"]["request"].as_str().unwrap_or(""), e["detail"]["ok"]))
        .collect();
    for want in ["request:true", "accept:true", "accept:false", "offer:true", "decline:true"] {
        assert!(actions.iter().any(|a| a == want), "missing {want} in {actions:?}");
    }
    skywin_recorder::verify(&core.app.cfg.audit_path()).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn camera_authority_gimbal_photos_and_points() {
    let (core, _sim) = single_link().await;
    let mut pay = Client::login(core.addr, "payload", "payload-1").await;
    let mut pilot = Client::login(core.addr, "pilot", "pilot-1").await;
    let mut cmdr = Client::login(core.addr, "cmdr", "cmd-1").await;
    pay.wait_connected().await;

    // Pilots do not control the camera.
    assert_eq!(outcome(&authority(&mut pilot, json!({"kind": "claim_payload"})).await), "not_permitted");
    let r = pay.request(json!({"type": "payload", "aircraft": 1, "command": {"kind": "center"}})).await;
    assert_eq!(outcome(&r), "no_authority", "camera authority first");
    assert_eq!(authority(&mut pay, json!({"kind": "claim_payload"})).await["status"], "ok");
    // Flight authority is untouched by camera authority.
    pay.wait_for("camera holder", 3, |c| c.aircraft()["payload_authority"]["station"] == "payload-1").await;
    assert!(pay.aircraft()["authority"].is_null());

    let r = pay.request(json!({"type": "payload", "aircraft": 1, "command": {"kind": "point", "pitch_deg": -30, "yaw_deg": 45}})).await;
    assert_eq!(outcome(&r), "accepted", "{r}");
    pay.wait_for("gimbal moved", 5, |c| {
        let g = &c.aircraft()["gimbal"];
        (g["pitch_deg"].as_f64().unwrap_or(0.0) + 30.0).abs() < 1.0 && (g["yaw_deg"].as_f64().unwrap_or(0.0) - 45.0).abs() < 1.0
    })
    .await;
    assert_eq!(outcome(&pay.request(json!({"type": "payload", "aircraft": 1, "command": {"kind": "take_photo"}})).await), "accepted");
    assert_eq!(outcome(&pay.request(json!({"type": "payload", "aircraft": 1, "command": {"kind": "start_recording"}})).await), "accepted");
    pay.wait_for("photo and recording", 5, |c| c.aircraft()["gimbal"]["photos"] == 1 && c.aircraft()["gimbal"]["recording"] == true).await;

    // The commander takes the camera; the payload operator is told and loses control.
    assert_eq!(authority(&mut cmdr, json!({"kind": "claim_payload"})).await["status"], "ok");
    pay.wait_for("told", 5, |c| c.notices.iter().any(|n| n.contains("took camera control"))).await;
    let r = pay.request(json!({"type": "payload", "aircraft": 1, "command": {"kind": "center"}})).await;
    assert_eq!(outcome(&r), "no_authority");

    // Points of interest: any operator marks one; every station sees it; observers cannot.
    let r = pay.request(json!({"type": "add_poi", "aircraft": 1, "lat": 8.9812, "lon": 38.7585, "name": "Vehicle at gate"})).await;
    assert_eq!(r["status"], "ok", "{r}");
    pilot.wait_for("poi on pilot station", 3, |c| c.snapshot["pois"].as_array().is_some_and(|p| p.iter().any(|x| x["name"] == "Vehicle at gate"))).await;
    let mut obs = Client::login(core.addr, "obs", "ops").await;
    let r = obs.request(json!({"type": "add_poi", "aircraft": 1, "lat": 8.98, "lon": 38.75, "name": "x"})).await;
    assert_eq!(r["code"], "not_permitted");
    let id = pilot.snapshot["pois"][0]["id"].as_u64().unwrap();
    assert_eq!(pilot.request(json!({"type": "remove_poi", "id": id})).await["status"], "ok");
    let audit = audit_lines(&core);
    for kind in ["payload", "poi", "poi_removed"] {
        assert!(audit.iter().any(|e| e["kind"] == kind), "no {kind} in audit");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remote_viewers_get_fewer_updates() {
    let (core, _sim) = single_link().await;
    let mut fast = Client::login(core.addr, "pilot", "pilot-1").await;
    let mut slow = Client::connect(core.addr).await;
    let r = slow
        .request(json!({"type": "login", "username": "obs", "password": PW, "station": "ops-remote", "max_rate_hz": 2}))
        .await;
    assert_eq!(r["status"], "logged_in");
    fast.wait_connected().await;

    async fn count(c: &mut Client, secs: u64) -> u32 {
        // Drop what queued up since sign-in, so only snapshots sent in the window count (a busy
        // machine otherwise counts a backlog as if the cap had been broken).
        while tokio::time::timeout(Duration::from_millis(50), c.recv()).await.is_ok() {}
        let end = Instant::now() + Duration::from_secs(secs);
        let mut n = 0;
        while Instant::now() < end {
            if c.recv().await["type"] == "snapshot" {
                n += 1;
            }
        }
        n
    }
    let (f, s) = tokio::join!(count(&mut fast, 3), count(&mut slow, 3));
    assert!(f >= 20, "full rate: {f} in 3 s");
    assert!((4..=8).contains(&s), "2 Hz cap: {s} in 3 s");
}
