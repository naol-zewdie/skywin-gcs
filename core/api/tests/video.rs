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
    cfg.video = vec![VideoConfig {
        listen: format!("127.0.0.1:{vport}"),
        aircraft: 1,
        hfov_deg: 48.0,
        vfov_deg: 27.0,
        record: true,
        terrain: Some(TerrainConfig::Flat { elevation_m: HOME_ALT, sigma_m: 2.0 }),
        webrtc_ips: vec![],
    }];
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

/// A WebRTC client standing in for the browser: offers one receive-only video track over
/// the station WebSocket, connects to the core's host candidate and collects H.264 frames.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_view_over_webrtc() {
    let (link, vport) = (free_udp_port(), free_udp_port());
    let mut cfg = config("live", vec![("radio", LinkRole::Primary, link)]);
    cfg.video = vec![VideoConfig {
        listen: format!("127.0.0.1:{vport}"),
        aircraft: 1,
        hfov_deg: 48.0,
        vfov_deg: 27.0,
        record: false,
        terrain: None,
        webrtc_ips: vec!["127.0.0.1".parse().unwrap()],
    }];
    let core = skywin_core::start(cfg, users()).await.unwrap_or_else(|e| panic!("core did not start: {e:#}"));
    let _sim = skywin_px4sim::spawn(skywin_px4sim::SimConfig {
        links: vec![format!("127.0.0.1:{link}")],
        video: Some(skywin_px4sim::video::SimVideo { target: format!("127.0.0.1:{vport}"), ..Default::default() }),
        ..Default::default()
    })
    .await
    .unwrap();
    // An observer may watch: the live view is read-only.
    let mut obs = Client::login(core.addr, "obs", "ops").await;
    obs.wait_for("video", 5, |c| video(c)["frames"].as_u64().unwrap_or(0) > 5).await;

    assert_eq!(obs.request(json!({"type": "video_offer", "aircraft": 2, "sdp": "v=0"})).await["code"], "no_video");
    assert_eq!(obs.request(json!({"type": "video_offer", "aircraft": 1, "sdp": "not sdp"})).await["code"], "bad_request");

    let (mut viewer, offer, pending) = viewer::Viewer::offer().await;
    let r = obs.request(json!({"type": "video_offer", "aircraft": 1, "sdp": offer})).await;
    assert_eq!(r["status"], "video_answer", "{r}");
    viewer.accept(pending, r["sdp"].as_str().unwrap());
    viewer.collect(30, std::time::Duration::from_secs(15)).await;
    assert!(viewer.connected, "ICE and DTLS completed");
    assert!(viewer.frames.len() >= 30, "received {} frames", viewer.frames.len());

    // The first frame is a key frame with its parameter sets, and no frame carries an access
    // unit delimiter.
    let types = |f: &Vec<u8>| skywin_core::webrtc::split_nals(f).iter().map(|n| n[0] & 0x1f).collect::<Vec<u8>>();
    let first = types(&viewer.frames[0]);
    assert!(first.contains(&7) && first.contains(&8) && first.contains(&5), "first frame NAL types {first:?}");
    assert!(viewer.frames.iter().all(|f| !types(f).contains(&9)));
    obs.wait_for("one viewer", 3, |c| video(c)["viewers"] == 1).await;

    // The viewer leaves: the core notices and the count drops.
    viewer.rtc.disconnect();
    drop(viewer);
    obs.wait_for("no viewers", 40, |c| video(c)["viewers"] == 0).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bookmarks_and_replay_export() {
    let (link, vport) = (free_udp_port(), free_udp_port());
    let mut cfg = config("export", vec![("radio", LinkRole::Primary, link)]);
    cfg.video = vec![VideoConfig {
        listen: format!("127.0.0.1:{vport}"),
        aircraft: 1,
        hfov_deg: 48.0,
        vfov_deg: 27.0,
        record: true,
        terrain: Some(TerrainConfig::Flat { elevation_m: HOME_ALT, sigma_m: 2.0 }),
        webrtc_ips: vec![],
    }];
    let data_dir = cfg.data_dir.clone();
    let core = skywin_core::start(cfg, users()).await.unwrap_or_else(|e| panic!("core did not start: {e:#}"));
    let _sim = skywin_px4sim::spawn(skywin_px4sim::SimConfig {
        links: vec![format!("127.0.0.1:{link}")],
        video: Some(skywin_px4sim::video::SimVideo { target: format!("127.0.0.1:{vport}"), ..Default::default() }),
        ..Default::default()
    })
    .await
    .unwrap();
    let mut lead = Client::login(core.addr, "lead", "lead-1").await;
    lead.wait_connected().await;
    lead.wait_for("video", 5, |c| video(c)["frames"].as_u64().unwrap_or(0) > 10).await;

    // Up to 30 m with the camera 60 degrees down, then start the procedure: recording starts.
    assert_eq!(lead.authority("claim").await["status"], "ok");
    assert_eq!(lead.request(json!({"type": "authority", "aircraft": 1, "action": {"kind": "claim_payload"}})).await["status"], "ok");
    assert_eq!(outcome(&lead.confirmed(json!({"kind": "arm"}), None).await), "accepted");
    lead.wait_for("armed", 5, |c| c.aircraft()["armed"] == true).await;
    assert_eq!(outcome(&lead.confirmed(json!({"kind": "takeoff", "altitude_m": 30}), None).await), "accepted");
    lead.wait_for("at 30 m", 30, |c| c.aircraft()["alt_rel_m"].as_f64().unwrap_or(0.0) > 29.0).await;
    let r = lead.request(json!({"type": "payload", "aircraft": 1, "command": {"kind": "point", "pitch_deg": -60, "yaw_deg": 0}})).await;
    assert_eq!(outcome(&r), "accepted", "{r}");
    lead.wait_for("gimbal at -60", 10, |c| (c.aircraft()["gimbal"]["pitch_deg"].as_f64().unwrap_or(0.0) + 60.0).abs() < 0.5).await;
    let r = lead.request(json!({"type": "start_procedure", "aircraft": 1, "procedure": "standard", "mission_id": null})).await;
    assert_eq!(r["status"], "ok", "{r}");
    lead.wait_for("recording", 3, |c| video(c)["recording"] == true).await;
    let record = lead.aircraft()["run"]["record_id"].as_str().unwrap().to_string();
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;

    // A bookmark carries the frame, the footprint and the frame centre.
    let r = lead.request(json!({"type": "add_bookmark", "aircraft": 1, "note": "  white van  ", "tag": "vehicle"})).await;
    assert_eq!(r["status"], "bookmarked", "{r}");
    let b = r["bookmark"].clone();
    assert_eq!((b["id"].as_u64(), b["note"].as_str(), b["tag"].as_str(), b["pose_source"].as_str()), (Some(1), Some("white van"), Some("vehicle"), Some("klv")));
    assert!(b["pts"].is_u64() && b["center"]["lat"].is_f64() && b["footprint"].as_array().unwrap().iter().all(|c| c.is_array()), "{b}");
    let r = lead.request(json!({"type": "add_bookmark", "aircraft": 1, "note": "", "tag": null})).await;
    assert_eq!(r["bookmark"]["id"], 2);
    lead.wait_for("bookmarks in the snapshot", 3, |c| video(c)["bookmarks"].as_array().is_some_and(|l| l.len() == 2)).await;
    let mut obs = Client::login(core.addr, "obs", "ops").await;
    assert_eq!(obs.request(json!({"type": "add_bookmark", "aircraft": 1, "note": "x", "tag": null})).await["code"], "not_permitted");
    assert_eq!(lead.request(json!({"type": "add_bookmark", "aircraft": 2, "note": "x", "tag": null})).await["code"], "no_video");
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;

    let r = confirm(&mut lead, json!({"type": "close_record", "aircraft": 1, "outcome": "aborted", "reason": "export test"})).await;
    assert_eq!(r["status"], "ok", "{r}");
    lead.wait_for("recording stopped", 3, |c| video(c)["recording"] == false).await;

    // The export manifest ties the video to the flight log.
    let dir = data_dir.join("records");
    let m: Value = serde_json::from_slice(&std::fs::read(dir.join(format!("{record}-video.export.json"))).unwrap()).unwrap();
    assert_eq!((m["format"].as_str(), m["version"].as_u64(), m["record"].as_str()), (Some("skywin-video-export"), Some(1), Some(record.as_str())));
    // The parameter sets a player needs if the file starts between them: SPS then PPS.
    let sets = hex::decode(m["video"]["h264_parameter_sets"].as_str().unwrap()).unwrap();
    let types: Vec<u8> = skywin_core::webrtc::split_nals(&sets).iter().map(|n| n[0] & 0x1f).collect();
    assert_eq!(types, vec![7, 8]);
    for f in [&m["video"]["file"], &m["video"]["index"], &m["flight_log"]["file"]] {
        assert!(dir.join(f.as_str().unwrap()).is_file(), "{f} is in the package");
    }
    let points = m["clock"]["points"].as_array().unwrap();
    assert!(points.len() >= 3, "a clock point a second: {points:?}");
    let log_start = m["flight_log"]["start_utc_ms"].as_u64().unwrap();
    let video_start = m["clock"]["start_utc_ms"].as_u64().unwrap();
    assert_eq!(m["video_offset_ms"].as_i64().unwrap(), video_start as i64 - log_start as i64);
    // Both start with the record: the video's first clock point and the flight log's first frame
    // are close together, either way round.
    assert!((-1500..1500).contains(&m["video_offset_ms"].as_i64().unwrap()), "offset {}", m["video_offset_ms"]);
    // The first frame of the flight log really is at start_utc_ms.
    assert_eq!(skywin_core::export::tlog_start_utc_ms(&dir.join(format!("{record}.tlog"))).unwrap(), Some(log_start));

    // A bookmark's frame, put through the clock rule, lands at the bookmark's time.
    let mb = &m["bookmarks"][0];
    assert_eq!(mb["note"], "white van");
    let pts = mb["pts"].as_u64().unwrap();
    let p = points.iter().rev().find(|p| p["pts"].as_u64().unwrap() <= pts).unwrap_or(&points[0]);
    let utc = p["utc_ms"].as_i64().unwrap() + (pts as i64 - p["pts"].as_i64().unwrap()) / 90;
    assert!((utc - mb["t_utc_ms"].as_i64().unwrap()).abs() < 300, "frame time {utc} vs bookmark {}", mb["t_utc_ms"]);

    // The index has the bookmark lines; the record notes them and the export.
    let index = std::fs::read_to_string(dir.join(format!("{record}-video.index.jsonl"))).unwrap();
    assert_eq!(index.lines().filter(|l| l.contains("\"t\":\"bookmark\"")).count(), 2);
    let rec = lead.request(json!({"type": "get_record", "record_id": record})).await["record"].clone();
    let events = rec["commands"].to_string();
    assert!(events.contains("bookmarked the video at") && events.contains("(vehicle: white van)"), "{events}");
    assert!(events.contains("2 bookmarks") && events.contains("export.json"), "{events}");
}

/// Elevation tiles (NF-05): with an SRTM-style tile whose ground lies 20 m below the
/// simulator's home, the frame centre lands where that ground is, not where level ground at
/// home height would put it. A folder without tiles stops the core at start-up.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn elevation_tiles_place_the_frame_centre() {
    const GROUND: f64 = HOME_ALT - 20.0;
    let tiles = std::env::temp_dir().join(format!("skywin-e2e-hgt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tiles);
    std::fs::create_dir_all(&tiles).unwrap();
    let video_cfg = |vport: u16, dir: &std::path::Path| VideoConfig {
        listen: format!("127.0.0.1:{vport}"),
        aircraft: 1,
        hfov_deg: 48.0,
        vfov_deg: 27.0,
        record: false,
        terrain: Some(TerrainConfig::Hgt { dir: dir.to_path_buf(), sigma_m: 3.0 }),
        webrtc_ips: vec![],
    };

    // No tiles yet: the core refuses to start rather than run without its elevation model.
    let mut cfg = config("hgt-empty", vec![("radio", LinkRole::Primary, free_udp_port())]);
    cfg.video = vec![video_cfg(free_udp_port(), &tiles)];
    let err = skywin_core::start(cfg, users()).await.err().expect("no tiles must stop the core");
    assert!(format!("{err:#}").contains("no .hgt tiles"), "{err:#}");

    // One 3 arc-second tile covering the simulator's home (8.98°N, 38.76°E), level at GROUND.
    let sample = (GROUND as i16).to_be_bytes();
    std::fs::write(tiles.join("N08E038.hgt"), sample.repeat(1201 * 1201)).unwrap();
    let (link, vport) = (free_udp_port(), free_udp_port());
    let mut cfg = config("hgt", vec![("radio", LinkRole::Primary, link)]);
    cfg.video = vec![video_cfg(vport, &tiles)];
    let core = skywin_core::start(cfg, users()).await.unwrap_or_else(|e| panic!("core did not start: {e:#}"));
    let _sim = skywin_px4sim::spawn(skywin_px4sim::SimConfig {
        links: vec![format!("127.0.0.1:{link}")],
        video: Some(skywin_px4sim::video::SimVideo { target: format!("127.0.0.1:{vport}"), ..Default::default() }),
        ..Default::default()
    })
    .await
    .unwrap();
    let mut lead = Client::login(core.addr, "lead", "lead-1").await;
    lead.wait_connected().await;
    lead.wait_for("video", 5, |c| video(c)["frames"].as_u64().unwrap_or(0) > 10).await;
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

    // About 50 m above the tile's ground: the centre is 50 / tan(60°) ≈ 29 m out, where level
    // ground at home height would give about 17 m.
    let a = lead.aircraft();
    let v = video(&lead);
    let here = (a["lat"].as_f64().unwrap(), a["lon"].as_f64().unwrap());
    let h = a["alt_amsl_m"].as_f64().unwrap() - GROUND;
    let center = (v["center"]["lat"].as_f64().unwrap(), v["center"]["lon"].as_f64().unwrap());
    let want = h / 60f64.to_radians().tan();
    assert!((dist(here, center) - want).abs() < 1.5, "centre {:.1} m out, expected {want:.1} m over the tile", dist(here, center));
    assert!((v["center"]["alt_m"].as_f64().unwrap_or(f64::NAN) - GROUND).abs() < 0.5, "{}", v["center"]);
    let r = lead.request(json!({"type": "geolocate", "aircraft": 1, "u": 0.5, "v": 0.5})).await;
    assert_eq!(r["status"], "geolocated", "{r}");
    std::fs::remove_dir_all(&tiles).ok();
}

/// Adaptive quality per viewer (VI-05): a viewer whose link loses a third of its packets gets
/// key frames only, and full rate again once its link has been clean for a while.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lossy_viewer_gets_key_frames_only() {
    use std::time::{Duration, Instant};
    let (link, vport) = (free_udp_port(), free_udp_port());
    let mut cfg = config("lossy", vec![("radio", LinkRole::Primary, link)]);
    cfg.video = vec![VideoConfig {
        listen: format!("127.0.0.1:{vport}"),
        aircraft: 1,
        hfov_deg: 48.0,
        vfov_deg: 27.0,
        record: false,
        terrain: None,
        webrtc_ips: vec!["127.0.0.1".parse().unwrap()],
    }];
    let core = skywin_core::start(cfg, users()).await.unwrap_or_else(|e| panic!("core did not start: {e:#}"));
    let _sim = skywin_px4sim::spawn(skywin_px4sim::SimConfig {
        links: vec![format!("127.0.0.1:{link}")],
        video: Some(skywin_px4sim::video::SimVideo { target: format!("127.0.0.1:{vport}"), ..Default::default() }),
        ..Default::default()
    })
    .await
    .unwrap();
    let mut obs = Client::login(core.addr, "obs", "ops").await;
    obs.wait_for("video", 5, |c| video(c)["frames"].as_u64().unwrap_or(0) > 5).await;
    let (mut viewer, offer, pending) = viewer::Viewer::offer().await;
    let r = obs.request(json!({"type": "video_offer", "aircraft": 1, "sdp": offer})).await;
    viewer.accept(pending, r["sdp"].as_str().unwrap());
    viewer.collect(30, Duration::from_secs(15)).await;
    assert!(viewer.frames.len() >= 30, "clean link: {} frames", viewer.frames.len());
    let idr = |f: &Vec<u8>| skywin_core::webrtc::split_nals(f).iter().any(|n| n[0] & 0x1f == 5);
    assert!(viewer.frames.iter().any(|f| !idr(f)), "full rate sends the frames between key frames");

    // Keep the viewer running while reading the station's snapshots.
    async fn slow_viewers(obs: &mut Client) -> u64 {
        while tokio::time::timeout(Duration::from_millis(20), obs.recv()).await.is_ok() {}
        video(obs)["viewers_slow"].as_u64().unwrap_or(0)
    }
    async fn until(viewer: &mut viewer::Viewer, obs: &mut Client, what: &str, within: Duration, want: u64) {
        let end = Instant::now() + within;
        loop {
            viewer.collect(usize::MAX, Duration::from_millis(500)).await;
            if slow_viewers(obs).await == want {
                return;
            }
            assert!(Instant::now() < end, "{what}: no change within {within:?}");
        }
    }

    // A third of the packets lost: the core drops this viewer to key frames only.
    viewer.lossy = true;
    until(&mut viewer, &mut obs, "key frames only", Duration::from_secs(15), 1).await;
    viewer.lossy = false;
    viewer.collect(usize::MAX, Duration::from_secs(1)).await;
    let n0 = viewer.frames.len();
    viewer.collect(usize::MAX, Duration::from_secs(4)).await;
    let reduced = &viewer.frames[n0..];
    assert!(!reduced.is_empty(), "key frames still arrive");
    assert!(reduced.iter().all(idr), "only key frames while reduced");
    assert!(reduced.len() <= 8, "{} frames in 4 s: not reduced", reduced.len());

    // Clean again: back to full rate after the wait.
    until(&mut viewer, &mut obs, "full rate", Duration::from_secs(25), 0).await;
    let n1 = viewer.frames.len();
    viewer.collect(usize::MAX, Duration::from_secs(3)).await;
    let full = &viewer.frames[n1..];
    assert!(full.len() >= 30 && full.iter().any(|f| !idr(f)), "{} frames in 3 s after recovery", full.len());
}

/// Two aircraft, each with its own payload on its own port: each aircraft shows its own
/// video and KLV, geolocation answers per aircraft, and a record records only its own
/// aircraft's payload.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_payloads_on_two_aircraft() {
    let (link, vport1, vport2) = (free_udp_port(), free_udp_port(), free_udp_port());
    let mut cfg = config("video-two", vec![("radio", LinkRole::Primary, link)]);
    let payload = |aircraft: u8, port: u16| VideoConfig {
        listen: format!("127.0.0.1:{port}"),
        aircraft,
        hfov_deg: 48.0,
        vfov_deg: 27.0,
        record: true,
        terrain: Some(TerrainConfig::Flat { elevation_m: HOME_ALT, sigma_m: 2.0 }),
        webrtc_ips: vec![],
    };
    cfg.video = vec![payload(1, vport1), payload(2, vport2)];
    let data_dir = cfg.data_dir.clone();
    let core = skywin_core::start(cfg, users()).await.unwrap_or_else(|e| panic!("core did not start: {e:#}"));
    let mut sims = Vec::new();
    for (id, port) in [(1u8, vport1), (2, vport2)] {
        sims.push(
            skywin_px4sim::spawn(skywin_px4sim::SimConfig {
                system_id: id,
                links: vec![format!("127.0.0.1:{link}")],
                video: Some(skywin_px4sim::video::SimVideo { target: format!("127.0.0.1:{port}"), ..Default::default() }),
                ..Default::default()
            })
            .await
            .unwrap(),
        );
    }

    let mut lead = Client::login(core.addr, "lead", "lead-1").await;
    let of = |c: &Client, id: u64| -> Value {
        c.snapshot["aircraft"].as_array().and_then(|l| l.iter().find(|a| a["system_id"] == id).cloned()).unwrap_or(Value::Null)
    };
    lead.wait_for("both aircraft with their own KLV", 10, |c| {
        [1, 2].iter().all(|&id| {
            let v = &of(c, id)["video"];
            v["freshness"]["stale"] == false && v["klv"] == true && v["readout"]["platform"] == format!("SIM-{id}")
        })
    })
    .await;

    for id in [1, 2] {
        let r = lead.request(json!({"type": "geolocate", "aircraft": id, "u": 0.5, "v": 0.5})).await;
        // Each aircraft's own pose answers; on the ground its camera may look too flat to give a point.
        assert!(r["status"] == "geolocated" || r["code"] == "near_horizon" || r["code"] == "no_intersection", "aircraft {id}: {r}");
    }
    assert_eq!(lead.request(json!({"type": "geolocate", "aircraft": 3, "u": 0.5, "v": 0.5})).await["code"], "no_video");

    // A record of aircraft 2 records aircraft 2's payload only.
    let r = lead.request(json!({"type": "start_procedure", "aircraft": 2, "procedure": "standard", "mission_id": null})).await;
    assert_eq!(r["status"], "ok", "{r}");
    lead.wait_for("aircraft 2 recording", 3, |c| of(c, 2)["video"]["recording"] == true).await;
    assert_eq!(of(&lead, 1)["video"]["recording"], false, "aircraft 1 has no record open");
    let record = of(&lead, 2)["run"]["record_id"].as_str().unwrap().to_string();
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let r = confirm(&mut lead, json!({"type": "close_record", "aircraft": 2, "outcome": "aborted", "reason": "two payloads test"})).await;
    assert_eq!(r["status"], "ok", "{r}");
    lead.wait_for("recording stopped", 3, |c| of(c, 2)["video"]["recording"] == false).await;
    let index = std::fs::read_to_string(data_dir.join("records").join(format!("{record}-video.index.jsonl"))).unwrap();
    assert!(index.contains("SIM-2") && !index.contains("SIM-1"), "the record holds aircraft 2's KLV only");
    let manifest: Value = serde_json::from_slice(&std::fs::read(data_dir.join("records").join(format!("{record}-video.export.json"))).unwrap()).unwrap();
    assert_eq!(manifest["aircraft"], 2, "{manifest}");
    drop(sims);
}
