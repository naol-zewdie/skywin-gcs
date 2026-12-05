//! Phase 6 end-to-end: MAVLink signing with managed keys (SE-03) against px4sim's model of
//! PX4 signing (`sim/px4sim/src/signing.rs`). px4sim is not evidence about PX4: the SITL and
//! bench rejection tests stay open (CLAUDE.md, plan section 11).

mod common;
use common::*;
use serde_json::{json, Value};
use skywin_core::config::{SigningConfig, SigningProtect};
use skywin_proto::api::LinkRole;
use skywin_proto::codec::{decode_datagram, encode};
use skywin_proto::mavlink::dialects::common::*;
use skywin_proto::MavMessage;
use std::time::Duration;

const PASSPHRASE: &str = "signing e2e passphrase";

fn signing(c: &Client) -> Value {
    c.aircraft()["signing"].clone()
}

/// An admin signing action, confirmed at tier 3 with a reason.
async fn signing_action(admin: &mut Client, kind: &str) -> Value {
    let r = admin.request(json!({"type": "signing", "aircraft": 1, "action": {"kind": kind}})).await;
    if r["status"] != "confirm_required" {
        return r;
    }
    assert_eq!(r["confirm"]["tier"], 3, "{r}");
    assert_eq!(r["confirm"]["reason_required"], true);
    let token = r["confirm"]["token"].as_str().unwrap().to_string();
    admin.request(json!({"type": "confirm", "token": token, "reason": "signing e2e"})).await
}

fn open_keys(data_dir: &std::path::Path, pw: &str) -> Result<skywin_signing::KeyStore, skywin_signing::StoreError> {
    skywin_signing::KeyStore::open(&data_dir.join("signing").join("keys.json"), skywin_signing::Protect::Passphrase(pw.into()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn keys_are_loaded_used_rotated_and_unsigned_commands_refused() {
    let link = free_udp_port();
    let mut cfg = config("signing", vec![("radio", LinkRole::Primary, link)]);
    cfg.signing = Some(SigningConfig { keys_file: None, protect: SigningProtect::PassphraseEnv("SKYWIN_TEST_UNUSED".into()) });
    cfg.signing_passphrase = Some(PASSPHRASE.into());
    let data_dir = cfg.data_dir.clone();
    let core = skywin_core::start(cfg.clone(), users()).await.unwrap_or_else(|e| panic!("core did not start: {e:#}"));
    // A second radio from the aircraft to an outsider on the same channel, who has no key.
    let outsider = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let sim = skywin_px4sim::spawn(skywin_px4sim::SimConfig {
        links: vec![format!("127.0.0.1:{link}"), outsider.local_addr().unwrap().to_string()],
        ..Default::default()
    })
    .await
    .unwrap();
    // The aircraft enforces signing once it holds a key.
    sim.set_param("MAV_SIGN_CFG", 2.0);

    let mut lead = Client::login(core.addr, "lead", "lead-1").await;
    let mut admin = Client::login(core.addr, "admin", "base").await;
    lead.wait_connected().await;
    lead.wait_for("signing state, no key yet", 5, |c| {
        let s = signing(c);
        s.is_object() && s["key_id"].is_null() && s["enforce"] == 2
    })
    .await;
    lead.wait_for("no-key alert", 3, |c| c.alerts["alerts"].to_string().contains("signing_no_key")).await;

    // Only an admin manages keys; nobody else can load one.
    assert_eq!(lead.request(json!({"type": "generate_key", "aircraft": 1})).await["code"], "not_permitted");
    assert_eq!(lead.request(json!({"type": "signing", "aircraft": 1, "action": {"kind": "load_key"}})).await["outcome"], "not_permitted");
    let r = signing_action(&mut admin, "load_key").await;
    assert_eq!(r["outcome"], "invalid", "no key yet: {r}");

    // Generate, then load: the aircraft signs with the new key and it becomes active.
    let r = admin.request(json!({"type": "generate_key", "aircraft": 1})).await;
    assert_eq!(r["status"], "signing_keys", "{r}");
    let k1 = r["keys"][0]["pending"]["id"].as_str().unwrap().to_string();
    assert!(r["keys"][0]["active"].is_null());
    let r = signing_action(&mut admin, "load_key").await;
    assert_eq!(r["outcome"], "accepted", "{r}");
    lead.wait_for("signed traffic with key 1", 5, |c| {
        let s = signing(c);
        s["key_id"] == k1.as_str() && s["pending_key_id"].is_null() && s["valid"].as_u64().unwrap_or(0) > 10 && s["unsigned"] == 0
    })
    .await;
    assert_eq!(signing(&lead)["invalid"], 0);
    assert_eq!(sim.signing.lock().unwrap().key.map(|k| skywin_signing::store::key_id(&k)), Some(k1.clone()));

    // Flying on signed messages: commands are accepted and the signed GCS heartbeat counts.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let refused_before = sim.signing.lock().unwrap().rejected_unsigned;
    assert_eq!(lead.authority("claim").await["status"], "ok");
    assert_eq!(outcome(&lead.confirmed(json!({"kind": "arm"}), None).await), "accepted");
    lead.wait_for("armed", 5, |c| c.aircraft()["armed"] == true).await;
    assert_eq!(outcome(&lead.confirmed(json!({"kind": "takeoff", "altitude_m": 15}), None).await), "accepted");
    lead.wait_for("airborne", 20, |c| c.aircraft()["alt_rel_m"].as_f64().unwrap_or(0.0) > 10.0).await;
    // Longer than a missing heartbeat would take to matter (COM_DL_LOSS_T is 10 s; shortened).
    sim.set_param("COM_DL_LOSS_T", 2.0);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!sim.vehicle.lock().unwrap().gcs_lost, "the signed GCS heartbeat is accepted");
    assert_eq!(sim.signing.lock().unwrap().rejected_unsigned, refused_before, "nothing from the core went unsigned");

    // The outsider, without the key: its unsigned command is dropped, and so is one signed
    // with another key. No acknowledgement comes back and the aircraft keeps flying.
    let mut buf = [0u8; 2048];
    let (_, aircraft_addr) = tokio::time::timeout(Duration::from_secs(2), outsider.recv_from(&mut buf)).await.unwrap().unwrap();
    let land = MavMessage::COMMAND_LONG(COMMAND_LONG_DATA {
        target_system: 1,
        target_component: 1,
        command: MavCmd::MAV_CMD_NAV_LAND,
        ..Default::default()
    });
    let commands_before = *sim.commands_received.lock().unwrap();
    let (u0, b0) = { let s = sim.signing.lock().unwrap(); (s.rejected_unsigned, s.rejected_bad) };
    outsider.send_to(&encode(255, 190, 0, &land), aircraft_addr).await.unwrap();
    let forged = skywin_signing::frame::sign(&encode(255, 190, 1, &land), &[0x5A; 32], 0, skywin_signing::frame::timestamp_now()).unwrap();
    outsider.send_to(&forged, aircraft_addr).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(1500);
    while let Ok(Ok((n, _))) = tokio::time::timeout_at(deadline, outsider.recv_from(&mut buf)).await {
        assert!(
            !decode_datagram(&buf[..n]).iter().any(|f| matches!(f.msg, Some(MavMessage::COMMAND_ACK(_)))),
            "no acknowledgement for a refused command"
        );
    }
    {
        let s = sim.signing.lock().unwrap();
        assert!(s.rejected_unsigned > u0, "the unsigned command was dropped");
        assert!(s.rejected_bad > b0, "the command signed with another key was dropped");
    }
    assert_eq!(*sim.commands_received.lock().unwrap(), commands_before, "neither reached the aircraft");
    assert!(lead.aircraft()["alt_rel_m"].as_f64().unwrap() > 10.0, "still flying");

    // Rotation (a lost laptop): the new key waits; loading it in the air is refused.
    assert_eq!(admin.request(json!({"type": "rotate_key", "aircraft": null, "reason": ""})).await["code"], "reason_required");
    let r = admin.request(json!({"type": "rotate_key", "aircraft": null, "reason": "laptop SW-L2 lost"})).await;
    let k2 = r["keys"][0]["pending"]["id"].as_str().unwrap().to_string();
    assert_ne!(k1, k2);
    assert_eq!(r["keys"][0]["active"]["id"], k1.as_str(), "the old key stays active until the new one is loaded");
    let r = signing_action(&mut admin, "load_key").await;
    assert_eq!(r["outcome"], "invalid", "{r}");
    assert!(r["detail"].as_str().unwrap().contains("disarmed on the ground"), "{r}");
    lead.recv().await;
    assert_eq!(signing(&lead)["key_id"], k1.as_str(), "still signing with key 1");

    // Land; then the new key loads and replaces the old one, which goes to the history.
    assert_eq!(outcome(&lead.confirmed(json!({"kind": "land"}), None).await), "accepted");
    lead.wait_for("landed and disarmed", 40, |c| c.aircraft()["armed"] == false && c.aircraft()["landed"] == "on_ground").await;
    let r = signing_action(&mut admin, "load_key").await;
    assert_eq!(r["outcome"], "accepted", "{r}");
    lead.wait_for("signed with key 2", 5, |c| signing(c)["key_id"] == k2.as_str() && signing(c)["valid"].as_u64().unwrap_or(0) > 5).await;
    let r = admin.request(json!({"type": "signing_keys"})).await;
    let h = &r["keys"][0]["history"];
    assert_eq!(h[0]["key"]["id"], k1.as_str(), "{r}");
    assert_eq!((h[0]["ended"].as_str(), h[0]["end_reason"].as_str()), (Some("replaced"), Some("laptop SW-L2 lost")));
    assert!(r["keys"][0]["active"]["loaded_utc_ms"].is_u64());

    // The audit log names every step by key id and never holds a key.
    let audit = audit_lines(&core);
    let signing_events: Vec<&Value> = audit.iter().filter(|e| e["kind"] == "signing").collect();
    let text = serde_json::to_string(&signing_events).unwrap();
    for needle in ["key_generated", "key_rotated", "load_key", &k1, &k2] {
        assert!(text.contains(needle), "audit lacks {needle}: {text}");
    }
    let keys = open_keys(&data_dir, PASSPHRASE).unwrap();
    let raw_key = hex::encode(keys.active(1).unwrap().1);
    let whole_audit = std::fs::read_to_string(core.app.cfg.audit_path()).unwrap();
    assert!(!whole_audit.contains(&raw_key), "no key in the audit log");
    assert!(!std::fs::read_to_string(data_dir.join("signing").join("keys.json")).unwrap().contains(&raw_key), "no key in the clear on disk");

    // A second core on the same data folder is refused while this one runs.
    let mut second = cfg.clone();
    second.listen = "127.0.0.1:0".into();
    second.links = config("signing", vec![("radio", LinkRole::Primary, free_udp_port())]).links;
    let err = skywin_core::start(second, users()).await.err().expect("a second core on the same data must not start");
    assert!(format!("{err:#}").contains("another core is running"), "{err:#}");

    // A wrong passphrase stops a station from starting rather than letting it run unsigned.
    let keys_file = data_dir.join("signing").join("keys.json");
    let mut wrong = config("signing", vec![("radio", LinkRole::Primary, free_udp_port())]);
    wrong.signing = Some(SigningConfig { keys_file: Some(keys_file.clone()), protect: SigningProtect::PassphraseEnv("SKYWIN_TEST_UNUSED".into()) });
    wrong.signing_passphrase = Some("not the right passphrase".into());
    let err = skywin_core::start(wrong.clone(), users()).await.err().expect("a wrong passphrase must stop the core");
    assert!(format!("{err:#}").contains("cannot be opened"), "{err:#}");
    let mut missing = wrong.clone();
    missing.signing_passphrase = None;
    let err = skywin_core::start(missing, users()).await.err().expect("a missing passphrase must stop the core");
    assert!(format!("{err:#}").contains("SKYWIN_TEST_UNUSED"), "{err:#}");
}
