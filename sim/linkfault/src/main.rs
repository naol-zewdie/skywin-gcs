//! linkfault --listen 127.0.0.1:14560 --forward 127.0.0.1:14550 [--loss 20] [--latency 500]
//!
//! While running, type on stdin: `loss <pct>`, `latency <ms>`, `down`, `up`, `stats`.

use skywin_linkfault::Proxy;
use tokio::io::{AsyncBufReadExt, BufReader};

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let listen = arg(&args, "--listen").unwrap_or_else(|| "127.0.0.1:14560".into());
    let forward = arg(&args, "--forward").unwrap_or_else(|| "127.0.0.1:14550".into());
    let p = Proxy::spawn(&listen, &forward).await?;
    if let Some(l) = arg(&args, "--loss").and_then(|v| v.parse().ok()) {
        p.set_loss_pct(l);
    }
    if let Some(l) = arg(&args, "--latency").and_then(|v| v.parse().ok()) {
        p.set_latency_ms(l);
    }
    eprintln!("linkfault: {listen} <-> {forward}. Commands: loss <pct> | latency <ms> | down | up | stats");
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        let parts: Vec<&str> = line.split_whitespace().collect();
        match parts.as_slice() {
            ["loss", v] => p.set_loss_pct(v.parse().unwrap_or(0.0)),
            ["latency", v] => p.set_latency_ms(v.parse().unwrap_or(0)),
            ["down"] => p.set_down(true),
            ["up"] => p.set_down(false),
            ["stats"] => {
                let (a, b) = p.counts();
                eprintln!("passed {a}, dropped {b}");
            }
            _ => eprintln!("unknown command"),
        }
    }
    std::future::pending::<()>().await;
    Ok(())
}
