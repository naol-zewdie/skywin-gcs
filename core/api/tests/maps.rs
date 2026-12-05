//! Offline maps end to end (NF-05): a package built and signed, installed with the core
//! stopped, announced to the stations, its tiles served, and its coverage and elevation used
//! by mission validation.

mod common;

use common::*;
use futures_util::StreamExt;
use serde_json::{json, Value};
use skywin_proto::api::LinkRole;

const HOME: (f64, f64) = (8.9806, 38.7578);

/// A signed demo package (synthetic imagery about 1.2 km around home, zooms 14 to 16, and the
/// demo hill's elevation), with a folder trusting its key.
fn package(dir: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let (key, _) = skywin_release::SigningKey::generate().unwrap();
    let keys = dir.join("keys");
    std::fs::create_dir_all(&keys).unwrap();
    std::fs::write(keys.join("maps.pub"), format!("# test map key\n{}\n", key.public().to_hex())).unwrap();
    skywin_maps::synth::write_tiles(&dir.join("tiles"), HOME.0, HOME.1, 1200.0, 14..=16).unwrap();
    skywin_maps::synth::write_hgt(&dir.join("hgt"), 8, 38, skywin_maps::synth::demo_height).unwrap();
    let pkg = dir.join("demo-1.0.0");
    let o = skywin_maps::BuildOptions {
        tiles_dir: &dir.join("tiles"),
        tms: false,
        elevation_dir: Some(&dir.join("hgt")),
        area: "demo",
        name: "Demo area",
        version: "1.0.0",
        attribution: "Synthetic test imagery",
        coverage_zoom: None,
    };
    skywin_maps::build(&o, &key, &pkg, 1).unwrap();
    (pkg, keys)
}

async fn plan(c: &mut Client, template: &str, points: Value, alt: f64) -> Value {
    let r = c.request(json!({"type": "plan_mission", "aircraft": 1, "request": {"template": template, "points": points, "params": {"altitude_m": alt}}})).await;
    assert_eq!(r["status"], "mission_planned", "{r}");
    r["validation"].clone()
}

fn check<'a>(v: &'a Value, name: &str) -> &'a Value {
    v["checks"].as_array().unwrap().iter().find(|c| c["name"] == name).unwrap_or_else(|| panic!("no {name} in {v}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn installed_maps_are_served_and_used_to_validate_missions() {
    // reqwest needs a process-wide rustls provider.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let work = tmp_dir("maps-src");
    let (pkg, keys) = package(&work);
    let port = free_udp_port();
    let mut cfg = config("maps", vec![("radio", LinkRole::Primary, port)]);
    cfg.map_keys_dir = Some(keys);

    // Installed by an admin with the core stopped, and audited.
    let (info, m) = skywin_core::maps::install(&cfg, &pkg, "admin", false).unwrap();
    assert_eq!((info.area.as_str(), m.version.as_str()), ("demo", "1.0.0"));
    let data = cfg.data_dir.clone();

    let core = skywin_core::start(cfg, users()).await.unwrap_or_else(|e| panic!("core did not start: {e:#}"));
    let _sim = skywin_px4sim::spawn(skywin_px4sim::SimConfig { links: vec![format!("127.0.0.1:{port}")], ..Default::default() }).await.unwrap();
    // A second install while the core runs is refused.
    let again = skywin_core::maps::install(&core.app.cfg, &pkg, "admin", false).unwrap_err();
    assert!(format!("{again:#}").contains("core is running"), "{again:#}");

    // Every station learns the installed areas in its hello.
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/ws", core.addr)).await.unwrap();
    let hello: Value = match ws.next().await.unwrap().unwrap() {
        tokio_tungstenite::tungstenite::Message::Text(t) => serde_json::from_str(&t).unwrap(),
        other => panic!("{other:?}"),
    };
    let area = &hello["maps"][0];
    assert_eq!((area["area"].as_str(), area["version"].as_str(), area["elevation"].as_bool()), (Some("demo"), Some("1.0.0"), Some(true)));
    assert_eq!((area["min_zoom"].as_u64(), area["max_zoom"].as_u64()), (Some(14), Some(16)));

    // Tiles over HTTP; none where the area has none.
    let (x, y) = skywin_maps::pmtiles::tile_at(HOME.0, HOME.1, 16).unwrap();
    let r = reqwest::get(format!("http://{}/maps/demo/16/{x}/{y}", core.addr)).await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-type"], "image/png");
    assert!(r.bytes().await.unwrap().starts_with(b"\x89PNG"));
    // Stations add the version as a query, so a new version is never served from their cache.
    assert_eq!(reqwest::get(format!("http://{}/maps/demo/16/{x}/{y}?v=1.0.0", core.addr)).await.unwrap().status(), 200);
    for missing in [format!("16/{}/{y}", x + 50), format!("13/{}/{}", x / 8, y / 8)] {
        assert_eq!(reqwest::get(format!("http://{}/maps/demo/{missing}", core.addr)).await.unwrap().status(), 404, "{missing}");
    }
    assert_eq!(reqwest::get(format!("http://{}/maps/elsewhere/16/{x}/{y}", core.addr)).await.unwrap().status(), 404);

    let mut lead = Client::login(core.addr, "lead", "lead-1").await;
    lead.wait_connected().await;
    lead.wait_for("home", 10, |c| c.aircraft()["home"].is_object()).await;

    // A small survey next to home: inside the map, 20 m over level ground.
    let v = plan(&mut lead, "survey", json!([[8.98075, 38.75795], [8.98075, 38.75850], [8.98125, 38.75850], [8.98125, 38.75795]]), 20.0).await;
    assert_eq!(check(&v, "Offline map")["status"], "pass", "{v}");
    assert_eq!(check(&v, "Terrain clearance")["status"], "pass", "{v}");
    assert_eq!(check(&v, "Terrain clearance")["detail_tr"]["tpl"], "lowest {agl} above the ground, {along} along the route; limit {limit}, elevation model ±{sigma}");
    assert_eq!(v["ok"], true);

    // Straight over the demo hill (120 m) at 40 m above home: refused.
    let v = plan(&mut lead, "corridor", json!([[HOME.0, HOME.1], [8.9900, 38.7660]]), 40.0).await;
    let t = check(&v, "Terrain clearance");
    assert_eq!(t["status"], "fail", "{v}");
    assert!(t["detail"].as_str().unwrap().starts_with("only -"), "{t}");
    assert_eq!(v["ok"], false);

    // East beyond the imagery: a warning, not a pass.
    let v = plan(&mut lead, "corridor", json!([[HOME.0, HOME.1], [HOME.0, 38.7755]]), 40.0).await;
    let c = check(&v, "Offline map");
    assert_eq!(c["status"], "unknown", "{v}");
    assert!(c["detail"].as_str().unwrap().contains("outside the installed maps (Demo area 1.0.0)"), "{c}");

    let audit = std::fs::read_to_string(data.join("audit.jsonl")).unwrap();
    // The install is audited. The refusal while running is not: the running core owns the
    // hash-chained log, so nothing else may append to it (as for software updates).
    assert!(audit.contains("\"map_installed\""));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_damaged_map_stops_the_core() {
    let work = tmp_dir("maps-bad");
    let (pkg, keys) = package(&work);
    let mut cfg = config("maps-bad", vec![("radio", LinkRole::Primary, free_udp_port())]);
    cfg.map_keys_dir = Some(keys);
    skywin_core::maps::install(&cfg, &pkg, "admin", false).unwrap();
    let tiles = cfg.maps_dir().join("demo/versions/1.0.0/files/tiles.pmtiles");
    let mut b = std::fs::read(&tiles).unwrap();
    let n = b.len();
    b[n / 2] ^= 0x55;
    std::fs::write(&tiles, b).unwrap();
    let err = skywin_core::start(cfg, users()).await.err().expect("a damaged map must stop the core");
    let msg = format!("{err:#}");
    assert!(msg.contains("map area demo") && msg.contains("changed"), "{msg}");
}
