//! px4sim [--sysid 1] [--link 127.0.0.1:14550 ...] [--drain 1.0]
//!
//! Simulated PX4 quadcopter. Each `--link` is one radio sending to that GCS address.
//! Faults on stdin: `gps off|on`, `ekf off|on`, `battery <pct>|auto`, `link <n> down|up`,
//! `mute on|off` (stop answering commands), `status`.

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
            "--home" => {
                let p: Vec<f64> = v.split(',').filter_map(|x| x.parse().ok()).collect();
                if p.len() == 3 {
                    cfg.home_lat = p[0];
                    cfg.home_lon = p[1];
                    cfg.home_alt_amsl = p[2] as f32;
                }
            }
            "-h" | "--help" => {
                eprintln!("px4sim [--sysid N] [--link HOST:PORT]... [--drain X] [--home LAT,LON,ALT]");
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
