//! Installing updates and rolling back on a station (SE-05), run by an admin with
//! `skywin-core update`. The core never updates itself: these run only from the command line,
//! and only while the core is stopped (they take its lock, so it cannot start mid-install).
//! Each install and rollback goes into the station's audit log.

use crate::config::Config;
use anyhow::Context;
use skywin_recorder::{Actor, AuditLog};
use skywin_release::install::{Installer, State};
use std::path::{Path, PathBuf};

/// The install root when this binary runs from one: `<root>/versions/<v>/files/bin/<exe>`.
pub fn root_of_exe(exe: &Path) -> Option<PathBuf> {
    let bin = exe.parent()?;
    let files = bin.parent()?;
    let version = files.parent()?;
    let versions = version.parent()?;
    (bin.file_name()? == "bin" && files.file_name()? == "files" && versions.file_name()? == skywin_release::install::VERSIONS)
        .then(|| versions.parent().map(Path::to_path_buf))
        .flatten()
}

fn actor(cfg: &Config, by: &str) -> Actor {
    Actor { username: by.into(), roles: "admin".into(), station: cfg.station_name.clone() }
}

fn trusted(cfg: &Config) -> anyhow::Result<Vec<skywin_release::PublicKey>> {
    skywin_release::trusted_keys(&cfg.release_keys_dir).context("trusted release keys")
}

fn stopped(cfg: &Config) -> anyhow::Result<std::fs::File> {
    std::fs::create_dir_all(&cfg.data_dir)?;
    crate::take_core_lock(&cfg.data_dir).map_err(|_| {
        anyhow::anyhow!("the core is running: stop the station (land and disarm every aircraft first) before installing or rolling back")
    })
}

/// Verify and install a package; it becomes current and the old version is kept.
pub fn install(cfg: &Config, root: &Path, package: &Path, by: &str, allow_older: bool) -> anyhow::Result<skywin_release::Manifest> {
    let keys = trusted(cfg)?;
    let _lock = stopped(cfg)?;
    let before = Installer::new(root, None).state()?.current;
    let mut audit = AuditLog::open(&cfg.audit_path()).context("audit log")?;
    let result = Installer::new(root, None).install(package, &keys, by, allow_older, skywin_proto::time::utc_ms());
    match &result {
        Ok(m) => audit.append(
            "update",
            &actor(cfg, by),
            None,
            serde_json::json!({ "event": "installed", "version": m.version, "from": before, "commit": m.commit, "release_key": m.key_id }),
        )?,
        Err(e) => audit.append(
            "update",
            &actor(cfg, by),
            None,
            serde_json::json!({ "event": "install_refused", "package": package.display().to_string(), "error": e.to_string() }),
        )?,
    };
    Ok(result?)
}

/// Make the previous version current again.
pub fn rollback(cfg: &Config, root: &Path, by: &str) -> anyhow::Result<String> {
    let keys = trusted(cfg)?;
    let _lock = stopped(cfg)?;
    let before = Installer::new(root, None).state()?.current;
    let mut audit = AuditLog::open(&cfg.audit_path()).context("audit log")?;
    let result = Installer::new(root, None).rollback(&keys, by, skywin_proto::time::utc_ms());
    let detail = match &result {
        Ok(to) => serde_json::json!({ "event": "rolled_back", "version": to, "from": before }),
        Err(e) => serde_json::json!({ "event": "rollback_refused", "from": before, "error": e.to_string() }),
    };
    audit.append("update", &actor(cfg, by), None, detail)?;
    let to = result?;
    Ok(to)
}

pub fn status(root: &Path) -> anyhow::Result<State> {
    Ok(Installer::new(root, None).state()?)
}
