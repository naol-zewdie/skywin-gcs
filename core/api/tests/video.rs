//! Phase 5 end-to-end: the simulator's payload sends MPEG-TS with H.264 and KLV over UDP;
//! the core shows the video link, the camera footprint and frame centre in the snapshot,
//! answers click-to-geolocate, falls back to the telemetry pose without KLV, and records the
//! video into the mission record (plan section 9, ADR 0005).

mod common;
use common::*;
use serde_json::{json, Value};
use skywin_core::video::{TerrainConfig, VideoConfig};
use skywin_proto::api::LinkRole;

const HOME_ALT: f64 = 2355.0;

/// Horizontal metres between two [lat, lon] points (short distances).
fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
    let dn = (b.0 - a.0) * 111_320.0;
    let de = (b.1 - a.1) * 111_320.0 * a.0.to_radians().cos();
    dn.hypot(de)
}

fn video(c: &Client) -> Value {
    c.aircraft()["video"].clone()
}

async fn confirm(c: &mut Client, req: Value) -> Value {
    let r = c.request(req).await;
    assert_eq!(r["status"], "confirm_required", "{r}");
    let token = r["confirm"]["token"].as_str().unwrap().to_string();
    c.request(json!({"type": "confirm", "token": token, "reason": null})).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn video_footprint_geolocation_and_recording() {
    let (link, vport) = (free_udp_port(), free_udp_port());
    let mut cfg = config("video", vec![("radio", LinkRole::Primary, link)]);
    cfg.video = Some(VideoConfig {
        listen: format!("127.0.0.1:{vport}"),
        aircraft: 1,
        hfov_deg: 48.0,
        vfov_deg: 27.0,
        record: true,
        terrain: Some(TerrainConfig::Flat { elevation_m: HOME_ALT, sigma_m: 2.0 }),
    });
    let data_dir = cfg.data_dir.clone();
    let core = skywin_core::start(cfg, users()).await.unwrap_or_else(|e| panic!("core did not start: {e:#}"));
    let sim = skywin_px4sim::spawn(skywin_px4sim::SimConfig {
        links: vec![format!("127.0.0.1:{link}")],
        video: Some(skywin_px4sim::video::SimVideo { target: format!("127.0.0.1:{vport}"), ..Default::default() }),
        ..Default::default()
    })
    .await
    .unwrap();

    let mut lead = Client::login(core.addr, "lead", "lead-1").await;
    lead.wait_connected().await;
    lead.wait_for("video with KLV", 5, |c| {
        let v = video(c);
        v["freshness"]["stale"] == false && v["codec"] == "h264" && v["klv"] == true && v["pose_source"] == "klv" && v["frames"].as_u64().unwrap_or(0) > 10
    })
    .await;
    assert!(video(&lead)["readout"]["platform"] == "SIM-1", "{}", video(&lead));

    // Recording follows the mission record: on when the procedure starts, off when it closes.
    let r = lead.request(json!({"type": "start_procedure", "aircraft": 1, "procedure": "standard", "mission_id": null})).await;
    assert_eq!(r["status"], "ok", "{r}");
    let record = {
        lead.wait_for("recording", 3, |c| video(c)["recording"] == true).await;
        lead.aircraft()["run"]["record_id"].as_str().unwrap().to_string()
    };
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let r = confirm(&mut lead, json!({"type": "close_record", "aircraft": 1, "outcome": "aborted", "reason": "video test"})).await;
    assert_eq!(r["status"], "ok", "{r}");
    lead.wait_for("recording stopped", 3, |c| video(c)["recording"] == false).await;
    let ts = data_dir.join("records").join(format!("{record}-video.ts"));
    let size = std::fs::metadata(&ts).map(|m| m.len()).unwrap_or(0);
    assert!(size > 50_000 && size.is_multiple_of(188), "recorded {size} bytes at {}", ts.display());
    let index = std::fs::read_to_string(data_dir.join("records").join(format!("{record}-video.index.jsonl"))).unwrap();
    assert!(index.lines().filter(|l| l.contains("\"t\":\"klv\"")).count() >= 25, "a KLV line per frame");
    let rec = lead.request(json!({"type": "get_record", "record_id": record})).await["record"].clone();
    let events = rec["commands"].to_string();
    assert!(events.contains("video recording started") && events.contains("video recorded"), "{events}");

    // Fly to 30 m and point the camera 60 degrees down along the nose.
    assert_eq!(lead.authority("claim").await["status"], "ok");
    assert_eq!(lead.request(json!({"type": "authority", "aircraft": 1, "action": {"kind": "claim_payload"}})).await["status"], "ok");
    assert_eq!(outcome(&lead.confirmed(json!({"kind": "arm"}), None).await), "accepted");
    lead.wait_for("armed", 5, |c| c.aircraft()["armed"] == true).await;
    assert_eq!(outcome(&lead.confirmed(json!({"kind": "takeoff", "altitude_m": 30}), None).await), "accepted");
    lead.wait_for("at 30 m", 30, |c| c.aircraft()["alt_rel_m"].as_f64().unwrap_or(0.0) > 29.0).await;
    let r = lead.request(json!({"type": "payload", "aircraft": 1, "command": {"kind": "point", "pitch_deg": -60, "yaw_deg": 0}})).await;
    assert_eq!(outcome(&r), "accepted", "{r}");
    lead.wait_for("gimbal at -60", 10, |c| (c.aircraft()["gimbal"]["pitch_deg"].as_f64().unwrap_or(0.0) + 60.0).abs() < 0.5).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    lead.recv().await;

    // The frame centre lies along the camera's heading, height / tan(60°) out.
    let a = lead.aircraft();
    let v = video(&lead);
    assert_eq!(v["pose_source"], "klv");
    let here = (a["lat"].as_f64().unwrap(), a["lon"].as_f64().unwrap());
    let h = a["alt_amsl_m"].as_f64().unwrap() - HOME_ALT;
    let center = (v["center"]["lat"].as_f64().unwrap(), v["center"]["lon"].as_f64().unwrap());
    let want = h / 60f64.to_radians().tan();
    assert!((dist(here, center) - want).abs() < 1.5, "centre {:.1} m out, expected {want:.1} m", dist(here, center));
    let acc = v["center"]["accuracy_m"].as_f64().unwrap();
    assert!((2.0..30.0).contains(&acc), "accuracy {acc} m");
    let corners: Vec<Value> = v["footprint"].as_array().unwrap().clone();
    assert_eq!(corners.len(), 4);
    assert!(corners.iter().all(|c| c.is_array()), "all corners on the ground: {corners:?}");

    // Click-to-geolocate: the frame centre matches; the top of the frame is farther away.
    let r = lead.request(json!({"type": "geolocate", "aircraft": 1, "u": 0.5, "v": 0.5})).await;
    assert_eq!(r["status"], "geolocated", "{r}");
    assert_eq!(r["source"], "klv");
    let p = (r["point"]["lat"].as_f64().unwrap(), r["point"]["lon"].as_f64().unwrap());
    assert!(dist(p, center) < 1.0, "click and snapshot agree");
    let top = lead.request(json!({"type": "geolocate", "aircraft": 1, "u": 0.5, "v": 0.0})).await;
    assert!(dist(here, (top["point"]["lat"].as_f64().unwrap(), top["point"]["lon"].as_f64().unwrap())) > dist(here, center) + 5.0);
    assert_eq!(lead.request(json!({"type": "geolocate", "aircraft": 1, "u": 1.5, "v": 0.5})).await["code"], "bad_request");
    assert_eq!(lead.request(json!({"type": "geolocate", "aircraft": 2, "u": 0.5, "v": 0.5})).await["code"], "no_video");
    // Observers may ask too: it is read-only.
    let mut obs = Client::login(core.addr, "obs", "ops").await;
    assert_eq!(obs.request(json!({"type": "geolocate", "aircraft": 1, "u": 0.5, "v": 0.5})).await["status"], "geolocated");

    // Payload stops sending KLV: the pose comes from telemetry, with a larger radius, and the
    // centre stays where it was.
    sim.faults.lock().unwrap().klv_off = true;
    lead.wait_for("telemetry pose", 5, |c| video(c)["pose_source"] == "telemetry").await;
    let v = video(&lead);
    let tc = (v["center"]["lat"].as_f64().unwrap(), v["center"]["lon"].as_f64().unwrap());
    assert!(dist(tc, center) < 2.0, "telemetry centre {:.1} m from the KLV centre", dist(tc, center));
    assert!(v["center"]["accuracy_m"].as_f64().unwrap() > acc, "telemetry is less accurate");
    assert!(v["readout"].is_null(), "no stale KLV readout");
    let r = lead.request(json!({"type": "geolocate", "aircraft": 1, "u": 0.5, "v": 0.5})).await;
    assert_eq!(r["source"], "telemetry");

    // Camera at the horizon: no centre, and geolocation refuses rather than guesses.
    let r = lead.request(json!({"type": "payload", "aircraft": 1, "command": {"kind": "point", "pitch_deg": 0, "yaw_deg": 0}})).await;
    assert_eq!(outcome(&r), "accepted");
    lead.wait_for("no centre at the horizon", 10, |c| video(c)["center"].is_null() && video(c)["center_problem"].is_string()).await;
    assert_eq!(lead.request(json!({"type": "geolocate", "aircraft": 1, "u": 0.5, "v": 0.5})).await["code"], "near_horizon");
}
