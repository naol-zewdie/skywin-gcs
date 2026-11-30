//! End-to-end: simulated PX4 <-> (link-fault proxy) <-> core <-> WebSocket test client.
//!
//! The test client is deliberately a "modified client": it sends raw JSON, including requests
//! the UI would never offer, to prove the core enforces every rule itself (SE-01).

mod common;
use common::*;
use serde_json::json;
use skywin_proto::api::LinkRole;
use std::time::{Duration, Instant};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn flight_with_permissions_authority_tiers_and_audit() {
    let (core, sim) = single_link().await;
    let mut pilot = Client::login(core.addr, "pilot", "pilot-1").await;
    pilot.wait_connected().await;

    // Without authority, nothing flies.
    let r = pilot.command(json!({"kind": "arm"})).await;
    assert_eq!(outcome(&r), "no_authority", "{r}");

    // Observers and payload operators cannot fly or take authority, whatever they send.
    let mut obs = Client::login(core.addr, "obs", "ops-centre").await;
    assert_eq!(outcome(&obs.command(json!({"kind": "arm"})).await), "not_permitted");
    assert_eq!(outcome(&obs.authority("claim").await), "not_permitted");
    let mut payload = Client::login(core.addr, "payload", "payload-1").await;
    assert_eq!(outcome(&payload.command(json!({"kind": "flight_termination"})).await), "not_permitted");

    // Claim is tier 1: immediate.
    assert_eq!(pilot.authority("claim").await["status"], "ok");
    pilot.wait_for("authority shown", 5, |c| c.aircraft()["authority"]["station"] == "pilot-1").await;
    // A second pilot cannot claim it.
    let mut pilot2 = Client::login(core.addr, "pilot2", "pilot-2").await;
    assert_eq!(pilot2.authority("claim").await["status"], "error");
    assert_eq!(outcome(&pilot2.command(json!({"kind": "arm"})).await), "no_authority");

    // Take-off before arming is refused by the core's state rules.
    assert_eq!(outcome(&pilot.command(json!({"kind": "takeoff", "altitude_m": 15})).await), "invalid");

    // Tier 2: confirmation required, effect stated.
    let r = pilot.command(json!({"kind": "arm"})).await;
    assert_eq!(r["confirm"]["tier"], 2);
    assert!(r["confirm"]["effect"].as_str().unwrap().contains("Arm the motors"));
    let token = r["confirm"]["token"].as_str().unwrap().to_string();
    // Another session cannot use this token.
    assert_eq!(outcome(&pilot2.request(json!({"type": "confirm", "token": token, "reason": null})).await), "confirmation_expired");
    let r = pilot.request(json!({"type": "confirm", "token": token, "reason": null})).await;
    assert_eq!(outcome(&r), "accepted", "{r}");
    // Tokens are single-use.
    assert_eq!(outcome(&pilot.request(json!({"type": "confirm", "token": token, "reason": null})).await), "confirmation_expired");

    pilot.wait_for("armed", 5, |c| c.aircraft()["armed"] == true).await;
    let r = pilot.confirmed(json!({"kind": "takeoff", "altitude_m": 15}), None).await;
    assert_eq!(outcome(&r), "accepted", "{r}");
    pilot.wait_for("climb above 10 m", 20, |c| c.aircraft()["alt_rel_m"].as_f64().unwrap_or(0.0) > 10.0).await;

    // Normal disarm in the air is refused by the core; release is refused while airborne.
    assert_eq!(outcome(&pilot.command(json!({"kind": "disarm"})).await), "invalid");
    assert_eq!(pilot.authority("release").await["status"], "error");

    let r = pilot.confirmed(json!({"kind": "return_to_launch"}), None).await;
    assert_eq!(outcome(&r), "accepted");
    pilot.wait_for("RTL mode", 5, |c| c.aircraft()["mode"] == "return").await;

    // Every command attempt is audited, refusals included, and the chain verifies.
    let audit = audit_lines(&core);
    let results: Vec<String> = audit
        .iter()
        .filter(|e| e["kind"] == "command")
        .map(|e| format!("{}:{}", e["detail"]["request"].as_str().unwrap(), e["detail"]["result"].as_str().unwrap()))
        .collect();
    for want in ["arm:no_authority", "arm:not_permitted", "flight_termination:not_permitted", "takeoff:invalid", "arm:accepted", "takeoff:accepted", "disarm:invalid", "return_to_launch:accepted"] {
        assert!(results.iter().any(|r| r == want), "missing {want} in {results:?}");
    }
    let accepted = audit.iter().find(|e| e["detail"]["request"] == "arm" && e["detail"]["result"] == "accepted").unwrap();
    assert_eq!(accepted["actor"]["station"], "pilot-1");
    assert_eq!(accepted["detail"]["tier"], 2);
    assert!(audit.iter().any(|e| e["kind"] == "login" && e["actor"]["username"] == "obs"));
    let (_, n) = skywin_recorder::verify(&core.app.cfg.audit_path()).unwrap();
    assert_eq!(n as usize, audit.len());

    // The session was recorded as a tlog.
    let tlog = core.app.session_dir().unwrap().join("telemetry.tlog");
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(std::fs::metadata(tlog).unwrap().len() > 1000);
    assert!(*sim.commands_received.lock().unwrap() >= 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tier3_needs_reason_and_notifies_commanders() {
    let (core, sim) = single_link().await;
    let mut pilot = Client::login(core.addr, "pilot", "pilot-1").await;
    let mut cmdr = Client::login(core.addr, "cmdr", "command-1").await;
    pilot.wait_connected().await;
    pilot.authority("claim").await;

    let r = pilot.command(json!({"kind": "force_disarm"})).await;
    assert_eq!(r["confirm"]["tier"], 3);
    assert_eq!(r["confirm"]["reason_required"], true);
    assert_eq!(r["confirm"]["hold_ms"], 2000);
    assert!(r["confirm"]["warning"].is_string());
    let token = r["confirm"]["token"].as_str().unwrap().to_string();
    let r = pilot.request(json!({"type": "confirm", "token": token, "reason": ""})).await;
    assert_eq!(r["code"], "reason_required");
    // Still pending after a missing reason.
    let r = pilot.request(json!({"type": "confirm", "token": token, "reason": "bench test of force disarm"})).await;
    assert_eq!(outcome(&r), "accepted", "{r}");

    cmdr.wait_for("commander notice", 5, |c| c.notices.iter().any(|n| n.contains("force disarm"))).await;
    let audit = audit_lines(&core);
    let e = audit.iter().find(|e| e["detail"]["request"] == "force_disarm").unwrap();
    assert_eq!(e["detail"]["reason"], "bench test of force disarm");
    assert_eq!(e["detail"]["tier"], 3);
    drop(sim);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn commander_take_over_and_crash_grace_period() {
    let (core, _sim) = single_link().await;
    let mut pilot = Client::login(core.addr, "pilot", "pilot-1").await;
    pilot.wait_connected().await;
    assert_eq!(pilot.authority("claim").await["status"], "ok");

    // Pilots cannot take over.
    let mut pilot2 = Client::login(core.addr, "pilot2", "pilot-2").await;
    assert_eq!(outcome(&pilot2.authority("take_over").await), "not_permitted");

    let mut cmdr = Client::login(core.addr, "cmdr", "command-1").await;
    let r = cmdr.authority("take_over").await;
    assert_eq!(r["confirm"]["tier"], 3);
    assert!(r["confirm"]["warning"].as_str().unwrap().contains("pilot-1"));
    let token = r["confirm"]["token"].as_str().unwrap().to_string();
    let r = cmdr.request(json!({"type": "confirm", "token": token, "reason": "pilot station frozen"})).await;
    assert_eq!(r["status"], "ok", "{r}");
    pilot.wait_for("take-over notice", 5, |c| c.notices.iter().any(|n| n.contains("took command authority"))).await;
    assert_eq!(outcome(&pilot.command(json!({"kind": "hold"})).await), "no_authority");

    // The commander's client "crashes": authority is kept for the grace period (2 s here),
    // then lapses and is audited. No command is sent by the core on its own.
    let sent_before = *_sim.commands_received.lock().unwrap();
    drop(cmdr);
    pilot.wait_for("grace shown", 5, |c| c.aircraft()["authority"]["disconnected"] == true).await;
    pilot.wait_for("authority lapsed", 6, |c| c.aircraft()["authority"].is_null()).await;
    assert_eq!(*_sim.commands_received.lock().unwrap(), sent_before);
    let audit = audit_lines(&core);
    assert!(audit.iter().any(|e| e["kind"] == "authority" && e["detail"]["request"] == "lapse"));
    assert!(audit.iter().any(|e| e["detail"]["request"] == "take_over" && e["detail"]["reason"] == "pilot station frozen"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ack_timeout_is_reported_after_retries() {
    let (core, sim) = single_link().await;
    let mut pilot = Client::login(core.addr, "pilot", "pilot-1").await;
    pilot.wait_connected().await;
    pilot.authority("claim").await;
    sim.faults.lock().unwrap().ignore_commands = true;
    let t = Instant::now();
    let r = pilot.confirmed(json!({"kind": "arm"}), None).await;
    assert_eq!(outcome(&r), "timed_out", "{r}");
    assert!(t.elapsed() >= Duration::from_secs(5), "4 attempts x 1.5 s");
    assert_eq!(*sim.commands_received.lock().unwrap(), 4);
    let audit = audit_lines(&core);
    let e = audit.iter().find(|e| e["detail"]["result"] == "timed_out").unwrap();
    assert_eq!(e["detail"]["attempts"], 4);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn link_survives_50pct_loss_and_2s_latency_then_drop_and_recovery() {
    let core_port = free_udp_port();
    let core = skywin_core::start(config("faults", vec![("radio", LinkRole::Primary, core_port)]), users()).await.unwrap();
    let proxy = skywin_linkfault::Proxy::spawn("127.0.0.1:0", &format!("127.0.0.1:{core_port}")).await.unwrap();
    let _sim = skywin_px4sim::spawn(skywin_px4sim::SimConfig { links: vec![proxy.listen.to_string()], ..Default::default() })
        .await
        .unwrap();
    let mut c = Client::login(core.addr, "obs", "ops-centre").await;
    c.wait_connected().await;

    proxy.set_loss_pct(50.0);
    proxy.set_latency_ms(2000);
    tokio::time::sleep(Duration::from_millis(2500)).await; // let delayed packets start arriving
    let end = Instant::now() + Duration::from_secs(10);
    let mut samples = 0;
    while Instant::now() < end {
        c.recv().await;
        if c.snapshot.is_null() {
            continue;
        }
        samples += 1;
        assert_eq!(c.aircraft()["connected"], true, "aircraft dropped under 50% loss + 2 s latency");
    }
    assert!(samples > 50);
    let link = &c.snapshot["links"][0];
    assert!(link["loss_pct"].as_f64().unwrap() > 25.0, "{link}");
    assert_eq!(link["state"], "degraded");

    // Full drop: aircraft lost, critical alert.
    proxy.set_latency_ms(0);
    proxy.set_loss_pct(0.0);
    proxy.set_down(true);
    c.wait_for("aircraft lost", 8, |c| c.aircraft()["connected"] == false).await;
    c.wait_for("critical alert", 3, |c| {
        c.alerts["alerts"].as_array().is_some_and(|a| a.iter().any(|x| x["level"] == 1 && x["key"].as_str().unwrap().starts_with("aircraft_lost")))
    })
    .await;

    // Recovery without restarting anything.
    let t = Instant::now();
    proxy.set_down(false);
    c.wait_for("reconnect", 5, |c| c.aircraft()["connected"] == true).await;
    assert!(t.elapsed() < Duration::from_secs(3), "reconnected in {:?}", t.elapsed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failover_to_backup_and_back() {
    let (p1, p2) = (free_udp_port(), free_udp_port());
    let core = skywin_core::start(
        config("failover", vec![("radio", LinkRole::Primary, p1), ("starlink", LinkRole::Backup, p2)]),
        users(),
    )
    .await
    .unwrap();
    let sim = skywin_px4sim::spawn(skywin_px4sim::SimConfig {
        links: vec![format!("127.0.0.1:{p1}"), format!("127.0.0.1:{p2}")],
        ..Default::default()
    })
    .await
    .unwrap();
    let mut pilot = Client::login(core.addr, "pilot", "pilot-1").await;
    pilot.wait_connected().await;
    pilot.wait_for("primary active", 5, |c| c.aircraft()["active_link"] == "radio").await;
    pilot.authority("claim").await;

    // Duplicates from two links are merged: a status text appears once.
    sim.faults.lock().unwrap().gps_lost = true;
    let r = pilot.confirmed(json!({"kind": "arm"}), None).await;
    assert_eq!(outcome(&r), "vehicle_denied", "{r}");
    pilot
        .wait_for("preflight alert", 5, |c| {
            c.alerts["alerts"].as_array().is_some_and(|a| a.iter().any(|x| x["title"].as_str().unwrap_or("").contains("Preflight Fail")))
        })
        .await;
    let a = pilot.alerts["alerts"].as_array().unwrap().iter().find(|x| x["title"].as_str().unwrap().contains("Preflight Fail")).unwrap().clone();
    assert_eq!(a["count"], 1, "same STATUSTEXT over two links counted once: {a}");
    sim.faults.lock().unwrap().gps_lost = false;

    // Primary radio dies.
    sim.faults.lock().unwrap().link_down[0] = true;
    pilot.wait_for("backup active", 6, |c| c.aircraft()["active_link"] == "starlink").await;
    assert_eq!(pilot.aircraft()["connected"], true, "never dropped");
    let r = pilot.confirmed(json!({"kind": "arm"}), None).await;
    assert_eq!(outcome(&r), "accepted", "commands go over the backup: {r}");
    let audit = audit_lines(&core);
    let e = audit.iter().rev().find(|e| e["detail"]["result"] == "accepted").unwrap();
    assert_eq!(e["detail"]["link"], "starlink");
    pilot
        .wait_for("backup caution", 3, |c| {
            c.alerts["alerts"].as_array().is_some_and(|a| a.iter().any(|x| x["key"].as_str().unwrap().starts_with("on_backup")))
        })
        .await;

    sim.faults.lock().unwrap().link_down[0] = false;
    pilot.wait_for("primary again", 5, |c| c.aircraft()["active_link"] == "radio").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn critical_alert_reaches_client_quickly() {
    let (core, sim) = single_link().await;
    let mut c = Client::login(core.addr, "pilot", "pilot-1").await;
    c.wait_connected().await;
    let t = Instant::now();
    sim.faults.lock().unwrap().battery_pct = Some(10.0);
    c.wait_for("battery critical", 3, |c| {
        c.alerts["alerts"].as_array().is_some_and(|a| a.iter().any(|x| x["level"] == 1 && x["key"].as_str().unwrap().starts_with("battery_critical")))
    })
    .await;
    // Includes the simulator's own 2 Hz SYS_STATUS period; the core adds at most one 100 ms tick.
    let ms = t.elapsed().as_millis();
    println!("battery fault -> critical alert at client: {ms} ms");
    assert!(ms < 800, "{ms} ms");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bad_requests_and_unauthenticated_clients() {
    let (core, _sim) = single_link().await;
    let mut c = Client::connect(core.addr).await;
    let r = c.request(json!({"type": "command", "aircraft": 1, "command": {"kind": "arm"}})).await;
    assert_eq!(r["code"], "not_logged_in");
    let r = c.request(json!({"type": "login", "username": "pilot", "password": "nope", "station": "x"})).await;
    assert_eq!(r["code"], "bad_credentials");
    let r = c.request(json!({"type": "command", "aircraft": 1, "command": {"kind": "self_destruct"}})).await;
    assert_eq!(r["code"], "bad_request");
    assert!(c.snapshot.is_null(), "no telemetry before login");
    let audit = audit_lines(&core);
    assert!(audit.iter().any(|e| e["kind"] == "login_failed"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn closing_a_second_connection_of_a_session_keeps_authority() {
    let (core, _sim) = single_link().await;
    let mut pilot = Client::login(core.addr, "pilot", "pilot-1").await;
    pilot.wait_connected().await;
    pilot.authority("claim").await;
    let token = {
        // A second tab of the same session.
        let r = pilot.request(json!({"type": "ping"})).await;
        assert_eq!(r["status"], "ok");
        core.app.authority.lock().unwrap().holder(1).unwrap().session.clone()
    };
    let mut tab = Client::connect(core.addr).await;
    assert_eq!(tab.request(json!({"type": "resume", "token": token})).await["status"], "logged_in");
    drop(tab);
    tokio::time::sleep(Duration::from_millis(500)).await;
    pilot.wait_for("fresh snapshot", 2, |c| !c.snapshot.is_null()).await;
    pilot.recv().await;
    assert_eq!(pilot.aircraft()["authority"]["disconnected"], false, "the pilot's own connection is still open");
}
