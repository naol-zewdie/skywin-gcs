//! px4sim [--sysid 1] [--link 127.0.0.1:14550 ...] [--drain 1.0]
//!        [--video 127.0.0.1:5600 [--video-clip clip.h264] [--video-fov 48,27] [--no-klv]]
//!
//! Simulated PX4 quadcopter. Each `--link` is one radio sending to that GCS address.
//! Faults on stdin: `gps off|on`, `ekf off|on`, `battery <pct>|auto`, `link <n> down|up`,
//! `mute on|off` (stop answering commands), `klv off|on` (payload metadata), `status`.

use skywin_px4sim::video::SimVideo;
use skywin_px4sim::{spawn, SimConfig};
use tokio::io::{AsyncBufReadExt, BufReader};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let mut cfg = SimConfig { links: vec![], ..Default::default() };
    let mut i = 1;
    while i < args.len() {
        let v = args.get(i + 1).cloned().unwrap_or_default();
        match args[i].as_str() {
            "--sysid" => cfg.system_id = v.parse().unwrap_or(1),
            "--link" => cfg.links.push(v),
            "--drain" => cfg.battery_drain = v.parse().unwrap_or(1.0),
            "--video" => cfg.video.get_or_insert_with(SimVideo::default).target = v,
            "--video-clip" => cfg.video.get_or_insert_with(SimVideo::default).clip = Some(v.into()),
            "--video-fov" => {
                let p: Vec<f64> = v.split(',').filter_map(|x| x.parse().ok()).collect();
                if let [h, vf] = p.as_slice() {
                    let sv = cfg.video.get_or_insert_with(SimVideo::default);
                    (sv.hfov_deg, sv.vfov_deg) = (*h, *vf);
                }
            }
            "--no-klv" => {
                cfg.video.get_or_insert_with(SimVideo::default).klv = false;
                i += 1;
                continue;
            }
            "--home" => {
                let p: Vec<f64> = v.split(',').filter_map(|x| x.parse().ok()).collect();
                if p.len() == 3 {
                    cfg.home_lat = p[0];
                    cfg.home_lon = p[1];
                    cfg.home_alt_amsl = p[2] as f32;
                }
            }
            "-h" | "--help" => {
                eprintln!("px4sim [--sysid N] [--link HOST:PORT]... [--drain X] [--home LAT,LON,ALT] [--video HOST:PORT] [--video-clip FILE] [--video-fov H,V] [--no-klv]");
                return Ok(());
            }
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
        i += 2;
    }
    if cfg.links.is_empty() {
        cfg.links.push("127.0.0.1:14550".into());
    }
    let h = spawn(cfg.clone()).await?;
    eprintln!(
        "px4sim: system {} sending to {} — faults: gps off|on, ekf off|on, battery <pct>|auto, link <n> down|up, mute on|off, status",
        cfg.system_id,
        cfg.links.join(", ")
    );
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        let p: Vec<&str> = line.split_whitespace().collect();
        let mut f = h.faults.lock().unwrap();
        match p.as_slice() {
            ["gps", s] => f.gps_lost = *s == "off",
            ["ekf", s] => f.ekf_fail = *s == "off",
            ["battery", "auto"] => f.battery_pct = None,
            ["battery", v] => f.battery_pct = v.parse().ok(),
            ["mute", s] => f.ignore_commands = *s == "on",
            ["klv", s] => f.klv_off = *s == "off",
            ["readback", s] => f.corrupt_readback = *s == "bad",
            ["link", n, s] => {
                if let Some(slot) = n.parse::<usize>().ok().and_then(|n| f.link_down.get_mut(n)) {
                    *slot = *s == "down";
                }
            }
            ["status"] => {
                let v = h.vehicle.lock().unwrap();
                eprintln!(
                    "armed {} mode {:?} n {:.0} e {:.0} up {:.1} battery {:.0}%",
                    v.armed,
                    v.mode,
                    v.n,
                    v.e,
                    v.up,
                    v.battery_pct(&f)
                );
            }
            _ => eprintln!("unknown command"),
        }
    }
    std::future::pending::<()>().await;
    Ok(())
}
