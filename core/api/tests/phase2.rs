//! Phase 2 end-to-end: mission planning, upload with read-back, guided procedure with
//! automatic checks, overrides and launch gates, and the mission record (MD-01, PR-01..03,
//! DP-01). Runs against px4sim over two links.

mod common;
use common::*;
use serde_json::{json, Value};
use skywin_proto::api::LinkRole;

fn step(c: &Client, id: &str) -> Value {
    let run = &c.aircraft()["run"];
    for p in run["phases"].as_array().into_iter().flatten() {
        for s in p["steps"].as_array().into_iter().flatten() {
            if s["id"] == id {
                return s.clone();
            }
        }
    }
    Value::Null
}

async fn two_links(name: &str) -> (skywin_core::Core, skywin_px4sim::SimHandle) {
    let (p1, p2) = (free_udp_port(), free_udp_port());
    let core = skywin_core::start(config(name, vec![("radio", LinkRole::Primary, p1), ("starlink", LinkRole::Backup, p2)]), users())
        .await
        .unwrap();
    let sim = skywin_px4sim::spawn(skywin_px4sim::SimConfig {
        links: vec![format!("127.0.0.1:{p1}"), format!("127.0.0.1:{p2}")],
        ..Default::default()
    })
    .await
    .unwrap();
    (core, sim)
}

/// A small survey area just north-east of home (8.9806, 38.7578).
fn area() -> Value {
    json!([[8.98075, 38.75795], [8.98075, 38.75850], [8.98125, 38.75850], [8.98125, 38.75795]])
}

async fn plan(c: &mut Client, template: &str, points: Value, params: Value) -> Value {
    let r = c.request(json!({"type": "plan_mission", "aircraft": 1, "request": {"template": template, "points": points, "params": params}})).await;
    assert_eq!(r["status"], "mission_planned", "{r}");
    r
}

/// Request then confirm a phase 2 action; returns the final reply.
async fn confirm(c: &mut Client, req: Value, reason: Option<&str>) -> Value {
    let r = c.request(req).await;
    assert_eq!(r["status"], "confirm_required", "{r}");
    let token = r["confirm"]["token"].as_str().unwrap().to_string();
    c.request(json!({"type": "confirm", "token": token, "reason": reason})).await
}

async fn complete(c: &mut Client, id: &str, value: Option<f64>) -> Value {
    c.request(json!({"type": "complete_step", "aircraft": 1, "step": id, "value": value})).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn full_procedure_from_plan_to_closed_record() {
    let (core, _sim) = two_links("p2-full").await;
    let mut lead = Client::login(core.addr, "lead", "lead-1").await;
    lead.wait_connected().await;
    assert_eq!(lead.authority("claim").await["status"], "ok");

    let t = lead.request(json!({"type": "list_templates"})).await;
    assert_eq!(t["templates"].as_array().unwrap().len(), 3);
    assert_eq!(t["procedures"][0]["id"], "standard");

    // Observers cannot plan.
    let mut obs = Client::login(core.addr, "obs", "ops").await;
    let r = obs.request(json!({"type": "plan_mission", "aircraft": 1, "request": {"template": "survey", "points": area(), "params": {}}})).await;
    assert_eq!(r["code"], "not_permitted");

    let p = plan(&mut lead, "survey", area(), json!({"altitude_m": 20, "line_spacing_m": 25, "speed_ms": 10})).await;
    assert_eq!(p["validation"]["ok"], true, "{}", p["validation"]);
    let terrain = p["validation"]["checks"].as_array().unwrap().iter().find(|c| c["name"] == "Terrain clearance").unwrap().clone();
    assert_eq!(terrain["status"], "unknown", "no elevation model: never a pass");
    let mission_id = p["plan"]["id"].as_str().unwrap().to_string();

    let r = lead.request(json!({"type": "start_procedure", "aircraft": 1, "procedure": "standard", "mission_id": mission_id})).await;
    assert_eq!(r["status"], "ok", "{r}");
    lead.wait_for("run in snapshot", 3, |c| c.aircraft()["run"].is_object()).await;

    // Launch gate: arming is refused until the earlier phases are done.
    let r = lead.command(json!({"kind": "arm"})).await;
    assert_eq!(outcome(&r), "invalid");
    assert!(r["detail"].as_str().unwrap().contains("launch gate"), "{r}");

    // Pre-flight.
    for s in ["aircraft", "props"] {
        assert_eq!(complete(&mut lead, s, None).await["status"], "ok");
    }
    assert_eq!(complete(&mut lead, "battery_id", Some(7.0)).await["status"], "ok");
    lead.wait_for("battery check passes from telemetry", 5, |c| step(c, "battery_full")["status"] == "passed").await;
    assert_eq!(step(&lead, "battery_full")["by"], "core (automatic check)");
    // Too windy: the value fails and needs a commander override with a reason.
    assert_eq!(complete(&mut lead, "wind", Some(14.0)).await["status"], "ok");
    lead.wait_for("wind failed", 3, |c| step(c, "wind")["status"] == "failed").await;
    let ov = lead.request(json!({"type": "override_step", "aircraft": 1, "step": "wind"})).await;
    assert_eq!(ov["confirm"]["tier"], 3);
    let token = ov["confirm"]["token"].as_str().unwrap().to_string();
    assert_eq!(lead.request(json!({"type": "confirm", "token": token, "reason": ""})).await["code"], "reason_required");
    let r = lead.request(json!({"type": "confirm", "token": token, "reason": "gusts only; steady wind 8 m/s"})).await;
    assert_eq!(r["status"], "ok", "{r}");
    assert_eq!(complete(&mut lead, "airspace", None).await["status"], "ok");

    // Upload action: tier 2, then read back and compared.
    let r = confirm(&mut lead, json!({"type": "complete_step", "aircraft": 1, "step": "upload", "value": null}), None).await;
    assert_eq!(r["status"], "ok", "{r}");
    assert!(r["detail"].as_str().unwrap().contains("verified"));
    lead.wait_for("mission verified", 3, |c| c.aircraft()["mission"]["verified"] == true).await;
    let r = confirm(&mut lead, json!({"type": "complete_step", "aircraft": 1, "step": "go", "value": null}), None).await;
    assert_eq!(r["status"], "ok", "{r}");

    // Link checks pass automatically (two links up), then payload.
    lead.wait_for("link checks", 6, |c| step(c, "backup")["status"] == "passed" && step(c, "primary")["status"] == "passed").await;
    assert_eq!(complete(&mut lead, "camera", None).await["status"], "ok");

    // Launch phase: automatic gates plus the area check.
    lead.wait_for("launch checks", 6, |c| step(c, "mission")["status"] == "passed" && step(c, "gps")["status"] == "passed").await;
    assert_eq!(complete(&mut lead, "clear", None).await["status"], "ok");
    let r = lead.confirmed(json!({"kind": "arm"}), None).await;
    assert_eq!(outcome(&r), "accepted", "{r}");
    let r = lead.confirmed(json!({"kind": "start_mission"}), None).await;
    assert_eq!(outcome(&r), "accepted", "{r}");

    // The uploaded mission is flown to the end: take-off, lines, return, land, disarm.
    lead.wait_for("mission phase", 20, |c| step(c, "flying")["status"] == "passed").await;
    lead.wait_for("mission progress", 30, |c| c.aircraft()["mission"]["current_seq"].as_u64().unwrap_or(0) >= 4).await;
    lead.wait_for("landed and disarmed", 120, |c| step(c, "landed")["status"] == "passed").await;

    assert_eq!(complete(&mut lead, "safe", None).await["status"], "ok");
    assert_eq!(complete(&mut lead, "resting_voltage", Some(15.9)).await["status"], "ok");
    assert_eq!(complete(&mut lead, "damage", None).await["status"], "ok");
    let r = confirm(&mut lead, json!({"type": "complete_step", "aircraft": 1, "step": "crew", "value": null}), None).await;
    assert_eq!(r["status"], "ok", "{r}");
    let r = confirm(&mut lead, json!({"type": "close_record", "aircraft": 1, "outcome": "completed", "reason": null}), None).await;
    assert_eq!(r["status"], "ok", "{r}");

    // The record (DP-01).
    let record_id = lead.aircraft()["run"]["record_id"].as_str().map(String::from);
    let list = lead.request(json!({"type": "list_records"})).await;
    let item = &list["records"][0];
    assert_eq!(item["overrides"], 1);
    let id = record_id.unwrap_or_else(|| item["id"].as_str().unwrap().to_string());
    let rec = lead.request(json!({"type": "get_record", "record_id": id})).await["record"].clone();
    assert_eq!(rec["outcome"], "completed");
    assert_eq!(rec["overrides"][0]["id"], "wind");
    assert_eq!(rec["overrides"][0]["override_reason"], "gusts only; steady wind 8 m/s");
    assert!(rec["flight_duration_s"].as_f64().unwrap() > 10.0, "{}", rec["flight_duration_s"]);
    assert_eq!(rec["mission"]["id"], mission_id);
    assert!(rec["crew"].as_array().unwrap().iter().any(|c| c.as_str().unwrap().starts_with("lead")));
    let cmds: Vec<String> = rec["commands"].as_array().unwrap().iter().map(|e| e["text"].as_str().unwrap().to_string()).collect();
    for want in ["arm — invalid", "arm — accepted", "start mission — accepted", "mission upload"] {
        assert!(cmds.iter().any(|c| c.contains(want)), "missing {want} in {cmds:?}");
    }
    assert!(rec["tlog"].as_str().unwrap().ends_with("telemetry.tlog"));
    assert!(rec["steps"].as_array().unwrap().iter().all(|s| s["status"] != "pending"), "every step done");
    assert_eq!(rec["core_version"], skywin_proto::CORE_VERSION);

    // Audit chain still intact, with the phase 2 entries.
    let audit = audit_lines(&core);
    for kind in ["mission_plan", "mission_upload", "procedure_start", "procedure_override", "record_close"] {
        assert!(audit.iter().any(|e| e["kind"] == kind), "no {kind} in audit");
    }
    skywin_recorder::verify(&core.app.cfg.audit_path()).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn roles_gates_and_failed_verification() {
    let (core, sim) = two_links("p2-roles").await;
    let mut pilot = Client::login(core.addr, "pilot", "pilot-1").await;
    let mut cmdr = Client::login(core.addr, "cmdr", "cmd-1").await;
    pilot.wait_connected().await;
    pilot.authority("claim").await;

    let p = plan(&mut pilot, "corridor", json!([[8.9810, 38.7580], [8.9820, 38.7590]]), json!({"altitude_m": 30})).await;
    let mission_id = p["plan"]["id"].as_str().unwrap().to_string();
    let r = pilot.request(json!({"type": "start_procedure", "aircraft": 1, "procedure": "standard", "mission_id": mission_id})).await;
    assert_eq!(r["status"], "ok");
    // Only one open record per aircraft.
    let r = cmdr.request(json!({"type": "start_procedure", "aircraft": 1, "procedure": "standard", "mission_id": null})).await;
    assert_eq!(r["code"], "busy");

    // Separation of duties: the pilot cannot do commander steps, override or close.
    pilot.wait_for("run", 3, |c| c.aircraft()["run"].is_object()).await;
    assert_eq!(complete(&mut pilot, "wind", Some(3.0)).await["code"], "not_permitted");
    assert_eq!(pilot.request(json!({"type": "override_step", "aircraft": 1, "step": "props"})).await["code"], "override");
    assert_eq!(pilot.request(json!({"type": "close_record", "aircraft": 1, "outcome": "aborted", "reason": "test"})).await["code"], "not_permitted");
    // A later phase cannot be done first.
    let r = complete(&mut pilot, "clear", None).await;
    assert!(r["message"].as_str().unwrap().contains("earlier phases"), "{r}");
    // The commander can do commander steps; values in range pass.
    assert_eq!(complete(&mut cmdr, "wind", Some(3.0)).await["status"], "ok");

    // Read-back that does not match the plan fails the action step and leaves it unverified.
    sim.faults.lock().unwrap().corrupt_readback = true;
    let r = confirm(&mut pilot, json!({"type": "complete_step", "aircraft": 1, "step": "upload", "value": null}), None).await;
    assert_eq!(r["code"], "upload", "{r}");
    assert!(r["message"].as_str().unwrap().contains("differs"), "{r}");
    pilot.wait_for("upload failed", 3, |c| step(c, "upload")["status"] == "failed").await;
    assert_eq!(pilot.aircraft()["mission"]["verified"], false);
    assert_eq!(pilot.aircraft()["mission"]["uploaded"], true);
    // Fixed link: upload again and it verifies.
    sim.faults.lock().unwrap().corrupt_readback = false;
    let r = confirm(&mut pilot, json!({"type": "complete_step", "aircraft": 1, "step": "upload", "value": null}), None).await;
    assert_eq!(r["status"], "ok", "{r}");
    pilot.wait_for("upload passed", 3, |c| step(c, "upload")["status"] == "passed").await;

    // Uploading needs authority.
    let r = cmdr.request(json!({"type": "upload_mission", "aircraft": 1, "mission_id": mission_id})).await;
    assert_eq!(r["code"], "no_authority");

    // The gate still blocks arming: pre-flight is not finished (no sign-off yet).
    let r = pilot.command(json!({"kind": "arm"})).await;
    assert!(r["detail"].as_str().unwrap().contains("Pre-flight is not finished"), "{r}");

    // Aborting needs a reason, then the record closes and the gate no longer applies.
    let r = cmdr.request(json!({"type": "close_record", "aircraft": 1, "outcome": "aborted", "reason": null})).await;
    assert_eq!(r["code"], "reason_required");
    let r = confirm(&mut cmdr, json!({"type": "close_record", "aircraft": 1, "outcome": "aborted", "reason": "weather"}), None).await;
    assert_eq!(r["status"], "ok");
    let r = pilot.confirmed(json!({"kind": "arm"}), None).await;
    assert_eq!(outcome(&r), "accepted", "{r}");
}
