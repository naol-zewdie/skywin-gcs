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
    /// Install a signed update, roll back, or show the installed versions (SE-05). Run by an
    /// admin with the core stopped.
    Update {
        #[command(subcommand)]
        cmd: UpdateCmd,
        /// Install root (holding versions/ and state.json). Default: the root this binary
        /// was installed in.
        #[arg(long, global = true)]
        root: Option<PathBuf>,
    },
    /// Install, roll back or list offline map areas (NF-05). Run by an admin with the core
    /// stopped; packages are checked against the trusted keys.
    Maps {
        #[command(subcommand)]
        cmd: MapsCmd,
    },
    /// TLS certificate tools (SE-04).
    Tls {
        #[command(subcommand)]
        cmd: TlsCmd,
    },
}

#[derive(Subcommand)]
enum TlsCmd {
    /// Create a self-signed certificate for this field station. Name every host name and IP
    /// address the stations will type in the address bar.
    SelfSigned {
        /// Host name or IP address (repeat for several).
        #[arg(long = "name", required = true)]
        names: Vec<String>,
        /// Folder for cert.pem and key.pem.
        #[arg(long, default_value = "config/tls")]
        out: PathBuf,
    },
    /// Print the SHA-256 fingerprint of the configured certificate.
    Fingerprint,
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
enum UpdateCmd {
    /// Verify a release package against config/release-keys and install it. The current
    /// version is kept for rollback.
    Install {
        package: PathBuf,
        /// Who installs it, for the audit log.
        #[arg(long)]
        by: String,
        /// Allow a version older than the installed one.
        #[arg(long)]
        allow_older: bool,
    },
    /// Make the previous version current again.
    Rollback {
        #[arg(long)]
        by: String,
    },
    /// Show the current and previous versions and the install history.
    Status,
}

#[derive(Subcommand)]
enum MapsCmd {
    /// Verify a map package and install it; the area's current version is kept for rollback.
    Install {
        package: PathBuf,
        /// Who installs it, for the audit log.
        #[arg(long)]
        by: String,
        /// Allow a version older than the installed one.
        #[arg(long)]
        allow_older: bool,
    },
    /// Make an area's previous version current again.
    Rollback {
        area: String,
        #[arg(long)]
        by: String,
    },
    /// Show the installed areas and their versions.
    List,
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
            let mut cfg = Config::load(&cli.config)?;
            // An installed release serves its own station pages, next to its binary.
            if cfg.static_dir.is_none()
                && let Some(web) = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.parent()?.join("web")))
                && web.join("index.html").is_file()
            {
                cfg.static_dir = Some(web);
            }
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
            let scheme = if core.app.cfg.tls.is_some() { "https" } else { "http" };
            println!("Skywin core ready: {scheme}://{}", core.addr);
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
        Cmd::Tls { cmd: TlsCmd::SelfSigned { names, out } } => {
            let (cert_path, key_path) = (out.join("cert.pem"), out.join("key.pem"));
            if cert_path.exists() || key_path.exists() {
                anyhow::bail!("{} already holds a certificate; move it away first (stations trust the old one)", out.display());
            }
            std::fs::create_dir_all(&out)?;
            let (cert, key) = skywin_core::tls::self_signed(names.clone())?;
            std::fs::write(&cert_path, cert)?;
            std::fs::write(&key_path, key)?;
            println!("wrote {} and {} for {}", cert_path.display(), key_path.display(), names.join(", "));
            println!("SHA-256 fingerprint: {}", skywin_core::tls::fingerprint(&cert_path)?);
            println!("Keep key.pem on this machine only. Add to the station config:");
            println!("tls:\n  cert: {}\n  key: {}", cert_path.display(), key_path.display());
        }
        Cmd::Tls { cmd: TlsCmd::Fingerprint } => {
            let cfg = Config::load(&cli.config)?;
            let Some(t) = cfg.tls else { anyhow::bail!("no tls in {}", cli.config.display()) };
            println!("{}", skywin_core::tls::fingerprint(&t.cert)?);
        }
        Cmd::Update { cmd, root } => {
            let root = match root {
                Some(r) => r,
                None => std::env::current_exe()
                    .ok()
                    .and_then(|e| skywin_core::update::root_of_exe(&e))
                    .ok_or_else(|| anyhow::anyhow!("this binary is not in an install root: give --root"))?,
            };
            match cmd {
                UpdateCmd::Install { package, by, allow_older } => {
                    let cfg = Config::load(&cli.config)?;
                    let m = skywin_core::update::install(&cfg, &root, &package, &by, allow_older)?;
                    println!("installed {} (commit {}); the previous version is kept for rollback", m.version, m.commit.as_deref().unwrap_or("—"));
                }
                UpdateCmd::Rollback { by } => {
                    let cfg = Config::load(&cli.config)?;
                    println!("rolled back to {}", skywin_core::update::rollback(&cfg, &root, &by)?);
                }
                UpdateCmd::Status => {
                    let st = skywin_core::update::status(&root)?;
                    println!("current:  {}", st.current.as_deref().unwrap_or("—"));
                    println!("previous: {}", st.previous.as_deref().unwrap_or("—"));
                    for e in &st.history {
                        println!("{} {} {}{} by {}", e.utc_ms, e.event, e.version, e.from.as_ref().map(|f| format!(" (from {f})")).unwrap_or_default(), e.by);
                    }
                }
            }
        }
        Cmd::Maps { cmd } => {
            let cfg = Config::load(&cli.config)?;
            match cmd {
                MapsCmd::Install { package, by, allow_older } => {
                    let (info, m) = skywin_core::maps::install(&cfg, &package, &by, allow_older)?;
                    println!(
                        "installed map {} {} ({}), elevation {}; restart the core to use it",
                        info.area,
                        m.version,
                        info.name,
                        if info.elevation.is_empty() { "none" } else { "included" }
                    );
                }
                MapsCmd::Rollback { area, by } => {
                    println!("map {area} rolled back to {}; restart the core to use it", skywin_core::maps::rollback(&cfg, &area, &by)?);
                }
                MapsCmd::List => {
                    let areas = skywin_core::maps::status(&cfg)?;
                    if areas.is_empty() {
                        println!("no offline maps installed in {}", cfg.maps_dir().display());
                    }
                    for (area, st) in areas {
                        println!("{area}: current {}, previous {}", st.current.as_deref().unwrap_or("—"), st.previous.as_deref().unwrap_or("—"));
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
