use clap::{Parser, Subcommand};
use skywin_auth::UserStore;
use skywin_proto::api::Role;
use skywin_server::Config;
use std::io::BufRead;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "skywin-server", version, about = "Skywin operations server")]
struct Cli {
    /// Server configuration file.
    #[arg(long, short, global = true, default_value = "config/server.yaml")]
    config: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the server.
    Serve,
    /// Field stations allowed to sync.
    Stations {
        #[command(subcommand)]
        cmd: StationsCmd,
    },
    /// Operations-centre accounts.
    Users {
        #[command(subcommand)]
        cmd: UsersCmd,
    },
    /// TLS certificate tools (SE-04).
    Tls {
        #[command(subcommand)]
        cmd: TlsCmd,
    },
}

#[derive(Subcommand)]
enum StationsCmd {
    /// Register a station (or replace its key, e.g. after a lost laptop) and print its sync
    /// key once. Put the key in a file on that station and point `ops_server.key_file` at it.
    Add { name: String },
    List,
}

#[derive(Subcommand)]
enum UsersCmd {
    /// Add a user. The password is read from the first line of stdin.
    Add {
        username: String,
        #[arg(long)]
        name: String,
        #[arg(long = "role", required = true)]
        roles: Vec<String>,
    },
    List,
}

#[derive(Subcommand)]
enum TlsCmd {
    /// Create a self-signed certificate for this server.
    SelfSigned {
        #[arg(long = "name", required = true)]
        names: Vec<String>,
        #[arg(long, default_value = "config/tls-server")]
        out: PathBuf,
    },
}

fn parse_role(s: &str) -> anyhow::Result<Role> {
    Ok(match s.to_ascii_lowercase().as_str() {
        "pilot" => Role::Pilot,
        "payload" => Role::Payload,
        "commander" => Role::Commander,
        "observer" => Role::Observer,
        "admin" => Role::Admin,
        other => anyhow::bail!("unknown role {other}"),
    })
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Serve => {
            let cfg = Config::load(&cli.config)?;
            let users = UserStore::load(&cfg.users_file)?;
            let s = skywin_server::start(cfg, users).await?;
            let scheme = if s.app.cfg.tls.is_some() { "https" } else { "http" };
            println!("Skywin operations server ready: {scheme}://{}", s.addr);
            tokio::signal::ctrl_c().await?;
        }
        Cmd::Stations { cmd } => {
            let cfg = Config::load(&cli.config)?;
            let db = skywin_server::db::Db::connect(&cfg.database_url).await?;
            match cmd {
                StationsCmd::Add { name } => {
                    if !skywin_auth::valid_station(&name) {
                        anyhow::bail!("station names are 1-32 letters, digits, '-' or '_'");
                    }
                    let key = db.add_station(&name).await.map_err(|e| anyhow::anyhow!("{e}"))?;
                    println!("{key}");
                    eprintln!("Sync key for {name} (shown once; the server keeps only its hash). Any earlier key for {name} no longer works.");
                }
                StationsCmd::List => {
                    let v = db.stations().await.map_err(|e| anyhow::anyhow!("{e}"))?;
                    for s in v.as_array().into_iter().flatten() {
                        println!(
                            "{:<20} records {:<6} audit {:<8} last seen {}",
                            s["name"].as_str().unwrap_or(""),
                            s["records"],
                            s["audit_entries"],
                            s["last_seen_utc_ms"].as_i64().map_or("never".into(), |t| {
                                let mins = (skywin_proto::time::utc_ms() as i64 - t).max(0) / 60_000;
                                format!("{mins} min ago")
                            })
                        );
                    }
                }
            }
        }
        Cmd::Users { cmd } => {
            let cfg = Config::load(&cli.config)?;
            let mut store = UserStore::load(&cfg.users_file)?;
            match cmd {
                UsersCmd::Add { username, name, roles } => {
                    let roles = roles.iter().map(|r| parse_role(r)).collect::<anyhow::Result<Vec<_>>>()?;
                    eprintln!("password (one line on stdin):");
                    let mut pw = String::new();
                    std::io::stdin().lock().read_line(&mut pw)?;
                    store.add(&username, &name, roles, pw.trim_end_matches(['\r', '\n']))?;
                    println!("added {username}");
                }
                UsersCmd::List => {
                    for u in store.users() {
                        println!("{:<16} {}", u.username, u.display_name);
                    }
                }
            }
        }
        Cmd::Tls { cmd: TlsCmd::SelfSigned { names, out } } => {
            let (cert_path, key_path) = (out.join("cert.pem"), out.join("key.pem"));
            if cert_path.exists() || key_path.exists() {
                anyhow::bail!("{} already holds a certificate; move it away first (stations trust the old one)", out.display());
            }
            std::fs::create_dir_all(&out)?;
            let (cert, key) = skywin_tls::self_signed(names.clone())?;
            std::fs::write(&cert_path, cert)?;
            std::fs::write(&key_path, key)?;
            println!("wrote {} and {} for {}", cert_path.display(), key_path.display(), names.join(", "));
            println!("SHA-256 fingerprint: {}", skywin_tls::fingerprint(&cert_path)?);
            println!("Copy cert.pem to each station and set ops_server.ca_file to it. key.pem stays here.");
        }
    }
    Ok(())
}
