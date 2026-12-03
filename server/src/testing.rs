//! A private, throwaway PostgreSQL cluster for tests and the local demo: `initdb` into a temp
//! folder, start on a free port bound to 127.0.0.1, stop and delete on drop.
//!
//! Binaries come from `SKYWIN_PG_BIN`, else `tools/pgsql/bin` in the repository (the portable
//! EnterpriseDB build), else `PATH`. Tests call [`TempPg::start`] and skip with a message when
//! no PostgreSQL is available, so a machine without one still builds and runs everything else.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub struct TempPg {
    bin: PathBuf,
    dir: PathBuf,
    pub port: u16,
}

fn exe(bin: &Path, name: &str) -> PathBuf {
    let p = bin.join(if cfg!(windows) { format!("{name}.exe") } else { name.to_string() });
    if p.exists() { p } else { PathBuf::from(name) }
}

fn find_bin() -> Option<PathBuf> {
    if let Ok(b) = std::env::var("SKYWIN_PG_BIN") {
        return Some(PathBuf::from(b));
    }
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let local = repo.join("tools/pgsql/bin");
    if local.join(if cfg!(windows) { "initdb.exe" } else { "initdb" }).exists() {
        return Some(local);
    }
    // On PATH?
    Command::new("initdb").arg("--version").output().ok().filter(|o| o.status.success()).map(|_| PathBuf::new())
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

impl TempPg {
    /// `None` (with a message on stderr) when no PostgreSQL binaries are available.
    pub fn start(name: &str) -> Option<Self> {
        let Some(bin) = find_bin() else {
            eprintln!("SKIPPED {name}: no PostgreSQL found (set SKYWIN_PG_BIN or unpack the portable build into tools/pgsql)");
            return None;
        };
        let dir = std::env::temp_dir().join(format!("skywin-pg-{name}-{}-{}", std::process::id(), skywin_proto::time::utc_us()));
        let out = Command::new(exe(&bin, "initdb"))
            // No fsync: a throwaway cluster needs no durability, and syncing a fresh cluster can
            // take minutes on a busy disk.
            .args(["-U", "postgres", "--auth=trust", "-E", "UTF8", "--no-instructions", "--no-sync", "-D"])
            .arg(dir.join("data"))
            .output()
            .expect("run initdb");
        assert!(out.status.success(), "initdb failed: {}", String::from_utf8_lossy(&out.stderr));
        let port = free_port();
        let opts = format!("-p {port} -h 127.0.0.1 -c fsync=off -c synchronous_commit=off -c full_page_writes=off");
        // No pipes: the server pg_ctl launches inherits them and would keep them open, so
        // waiting for pg_ctl's output would never end (on Windows). Its log goes to pg.log.
        let ok = Command::new(exe(&bin, "pg_ctl"))
            .args(["start", "-w", "-t", "60", "-s", "-D"])
            .arg(dir.join("data"))
            .args(["-l"])
            .arg(dir.join("pg.log"))
            .args(["-o", &opts])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run pg_ctl");
        assert!(ok.success(), "pg_ctl start failed: {}", std::fs::read_to_string(dir.join("pg.log")).unwrap_or_default());
        Some(Self { bin, dir, port })
    }

    /// Connection string for the default `postgres` database.
    pub fn url(&self) -> String {
        format!("postgres://postgres@127.0.0.1:{}/postgres", self.port)
    }

    /// A scratch folder next to the cluster (logs, config files).
    pub fn scratch(&self) -> PathBuf {
        let p = self.dir.join("scratch");
        std::fs::create_dir_all(&p).unwrap();
        p
    }
}

impl Drop for TempPg {
    fn drop(&mut self) {
        let _ = Command::new(exe(&self.bin, "pg_ctl"))
            .args(["stop", "-m", "immediate", "-s", "-D"])
            .arg(self.dir.join("data"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
