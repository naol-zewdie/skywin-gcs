use clap::{Parser, Subcommand};
use skywin_auth::UserStore;
use skywin_core::config::Config;
use skywin_proto::api::Role;
use std::io::BufRead;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "skywin-core", version, about = "Skywin GCS core service")]
struct Cli {
    /// Station configuration file.
    #[arg(long, short, global = true, default_value = "config/station.yaml")]
    config: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the core service.
    Serve,
    /// Manage user accounts.
    Users {
        #[command(subcommand)]
        cmd: UsersCmd,
    },
    /// Audit log tools.
    Audit {
        #[command(subcommand)]
        cmd: AuditCmd,
    },
}

#[derive(Subcommand)]
enum UsersCmd {
    /// Add a user. The password is read from the first line of stdin.
    Add {
        username: String,
        #[arg(long)]
        name: String,
        /// pilot, payload, commander, observer or admin (repeat for several).
        #[arg(long = "role", required = true)]
        roles: Vec<String>,
    },
    List,
    /// Create demo accounts (pilot, payload, commander, observer) for simulation only.
    /// The shared password is read from the first line of stdin.
    SeedDemo,
}

#[derive(Subcommand)]
enum AuditCmd {
    /// Verify the hash chain of the audit log.
    Verify { path: Option<PathBuf> },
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

fn read_password() -> anyhow::Result<String> {
    eprintln!("password (one line on stdin):");
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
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
            let users = UserStore::load(&cfg.users_path())?;
            if users.users().is_empty() {
                tracing::warn!(
                    "no user accounts in {}: add one with `skywin-core users add`",
                    cfg.users_path().display()
                );
            }
            let core = skywin_core::start(cfg, users).await?;
            if let Some(dir) = core.app.session_dir() {
                tracing::info!(dir = %dir.display(), "recording this session");
            }
            println!("Skywin core ready: http://{}", core.addr);
            tokio::signal::ctrl_c().await?;
            tracing::info!("shutting down");
            core.app.audit("core_stop", &skywin_recorder::Actor::system(), None, serde_json::json!({}));
        }
        Cmd::Users { cmd } => {
            let cfg = Config::load(&cli.config)?;
            let mut store = UserStore::load(&cfg.users_path())?;
            match cmd {
                UsersCmd::Add { username, name, roles } => {
                    let roles = roles.iter().map(|r| parse_role(r)).collect::<anyhow::Result<Vec<_>>>()?;
                    store.add(&username, &name, roles, &read_password()?)?;
                    println!("added {username}");
                }
                UsersCmd::List => {
                    for u in store.users() {
                        let roles: Vec<String> = u.roles.iter().map(|r| format!("{r:?}").to_lowercase()).collect();
                        println!("{:<16} {:<24} {}{}", u.username, u.display_name, roles.join("+"), if u.disabled { " (disabled)" } else { "" });
                    }
                }
                UsersCmd::SeedDemo => {
                    let pw = read_password()?;
                    for (u, n, r) in [
                        ("pilot", "Demo Pilot", vec![Role::Pilot]),
                        ("payload", "Demo Payload Operator", vec![Role::Payload]),
                        ("commander", "Demo Commander", vec![Role::Commander]),
                        ("observer", "Demo Observer", vec![Role::Observer]),
                        // A small crew where one person holds several roles (section 2).
                        ("lead", "Demo Crew Lead", vec![Role::Pilot, Role::Payload, Role::Commander]),
                    ] {
                        match store.add(u, n, r, &pw) {
                            Ok(()) => println!("added {u}"),
                            Err(e) => println!("skipped {u}: {e}"),
                        }
                    }
                }
            }
        }
        Cmd::Audit { cmd: AuditCmd::Verify { path } } => {
            let path = match path {
                Some(p) => p,
                None => Config::load(&cli.config)?.audit_path(),
            };
            match skywin_recorder::verify(&path) {
                Ok((hash, n)) => println!("OK: {n} entries, chain intact, last hash {hash}"),
                Err(e) => {
                    eprintln!("BROKEN: {e}");
                    std::process::exit(1);
                }
            }
        }
    }
    Ok(())
}
