//! Installing a verified release on a station, and rolling back (SE-05).
//!
//! ```text
//! <root>/
//!   versions/1.0.0/   files/... plus the manifest and signature it was installed from
//!   versions/1.1.0/
//!   state.json        current and previous version, and every install and rollback
//! ```
//!
//! Each version sits in its own folder, so installing never overwrites the running one and the
//! previous version stays whole for rollback. Older versions are removed. An install or a
//! rollback is refused while the core is running (it holds `<data_dir>/core.lock`): updates are
//! installed by an admin with the station stopped, never automatically during operations.
//! Nothing here runs on its own.

use crate::{check_files, io, parse_version, verify_as, Manifest, PublicKey, ReleaseError, FILES, FORMAT, MANIFEST, SIGNATURE};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const STATE: &str = "state.json";
pub const VERSIONS: &str = "versions";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct State {
    pub current: Option<String>,
    pub previous: Option<String>,
    #[serde(default)]
    pub history: Vec<Event>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Event {
    /// `install` or `rollback`.
    pub event: String,
    pub version: String,
    pub from: Option<String>,
    pub utc_ms: u64,
    pub by: String,
    pub key_id: Option<String>,
    pub commit: Option<String>,
}

pub struct Installer {
    root: PathBuf,
    /// The core's lock file; while it is held, nothing is installed.
    core_lock: Option<PathBuf>,
    /// The package format this root holds (software releases unless [`Installer::for_format`]).
    format: String,
}

/// Whether a running core holds its lock. A missing file means no core has run there.
pub fn core_running(lock: &Path) -> bool {
    let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open(lock) else { return false };
    match f.try_lock() {
        Ok(()) => {
            let _ = f.unlock();
            false
        }
        Err(_) => true,
    }
}

impl Installer {
    pub fn new(root: &Path, core_lock: Option<&Path>) -> Self {
        Self { root: root.to_path_buf(), core_lock: core_lock.map(Path::to_path_buf), format: FORMAT.into() }
    }

    /// An installer for another package format (offline maps: one root per area).
    pub fn for_format(mut self, format: &str) -> Self {
        self.format = format.into();
        self
    }

    pub fn version_dir(&self, v: &str) -> PathBuf {
        self.root.join(VERSIONS).join(v)
    }

    pub fn state(&self) -> Result<State, ReleaseError> {
        let p = self.root.join(STATE);
        match std::fs::read(&p) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| ReleaseError::Invalid(format!("{}: {e}", p.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(io(p.display(), e)),
        }
    }

    fn save(&self, s: &State) -> Result<(), ReleaseError> {
        let p = self.root.join(STATE);
        let tmp = self.root.join("state.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(s).expect("serialisable")).map_err(|e| io(tmp.display(), e))?;
        std::fs::rename(&tmp, &p).map_err(|e| io(p.display(), e))
    }

    fn refuse_if_running(&self) -> Result<(), ReleaseError> {
        if let Some(l) = &self.core_lock
            && core_running(l)
        {
            return Err(ReleaseError::Invalid(
                "the core is running: stop the station (land and disarm every aircraft first) before installing or rolling back".into(),
            ));
        }
        Ok(())
    }

    /// Verify a package, copy it in beside the current version, check the copy, and make it
    /// current. The current version becomes the previous one, kept for rollback.
    pub fn install(&self, pkg: &Path, trusted: &[PublicKey], by: &str, allow_older: bool, now_utc_ms: u64) -> Result<Manifest, ReleaseError> {
        let m = verify_as(&self.format, pkg, trusted)?;
        self.refuse_if_running()?;
        let mut st = self.state()?;
        if st.current.as_deref() == Some(m.version.as_str()) {
            return Err(ReleaseError::Invalid(format!("{} is already the installed version", m.version)));
        }
        if let Some(cur) = st.current.as_deref().and_then(parse_version)
            && parse_version(&m.version).expect("verified") < cur
            && !allow_older
        {
            return Err(ReleaseError::Invalid(format!(
                "{} is older than the installed {}: to go back, roll back, or install with --allow-older",
                m.version,
                st.current.as_deref().unwrap_or("")
            )));
        }
        let dest = self.version_dir(&m.version);
        let partial = self.root.join(VERSIONS).join(format!("{}.partial", m.version));
        for d in [&dest, &partial] {
            if d.exists() {
                std::fs::remove_dir_all(d).map_err(|e| io(d.display(), e))?;
            }
        }
        copy_dir(&pkg.join(FILES), &partial.join(FILES))?;
        for f in [MANIFEST, SIGNATURE] {
            std::fs::copy(pkg.join(f), partial.join(f)).map_err(|e| io(f, e))?;
        }
        // What was copied is what was signed.
        check_files(&partial.join(FILES), &m)?;
        std::fs::rename(&partial, &dest).map_err(|e| io(dest.display(), e))?;
        let from = st.current.take();
        st.history.push(Event {
            event: "install".into(),
            version: m.version.clone(),
            from: from.clone(),
            utc_ms: now_utc_ms,
            by: by.into(),
            key_id: Some(m.key_id.clone()),
            commit: m.commit.clone(),
        });
        st.previous = from;
        st.current = Some(m.version.clone());
        self.save(&st)?;
        self.prune(&st)?;
        Ok(m)
    }

    /// Make the previous version current again, after checking it is still whole and signed.
    pub fn rollback(&self, trusted: &[PublicKey], by: &str, now_utc_ms: u64) -> Result<String, ReleaseError> {
        self.refuse_if_running()?;
        let mut st = self.state()?;
        let Some(prev) = st.previous.clone() else {
            return Err(ReleaseError::Invalid("there is no previous version to roll back to".into()));
        };
        let m = verify_as(&self.format, &self.version_dir(&prev), trusted)?;
        let from = st.current.take();
        st.history.push(Event { event: "rollback".into(), version: prev.clone(), from: from.clone(), utc_ms: now_utc_ms, by: by.into(), key_id: Some(m.key_id), commit: m.commit });
        st.current = Some(prev.clone());
        st.previous = from;
        self.save(&st)?;
        Ok(prev)
    }

    /// The installed folder of the current version, checked against its signed manifest.
    pub fn current(&self, trusted: &[PublicKey]) -> Result<(Manifest, PathBuf), ReleaseError> {
        let st = self.state()?;
        let v = st.current.ok_or_else(|| ReleaseError::Invalid(format!("nothing installed in {}", self.root.display())))?;
        let dir = self.version_dir(&v);
        Ok((verify_as(&self.format, &dir, trusted)?, dir.join(FILES)))
    }

    fn prune(&self, st: &State) -> Result<(), ReleaseError> {
        let keep: Vec<&str> = [st.current.as_deref(), st.previous.as_deref()].into_iter().flatten().collect();
        let dir = self.root.join(VERSIONS);
        for e in std::fs::read_dir(&dir).map_err(|e| io(dir.display(), e))? {
            let e = e.map_err(|e| io(dir.display(), e))?;
            let name = e.file_name().to_string_lossy().into_owned();
            if !keep.contains(&name.as_str()) && e.path().is_dir() {
                // A version still in use (a file open) stays until the next install.
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
        Ok(())
    }
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), ReleaseError> {
    for rel in crate::walk(from)? {
        let src = crate::safe_path(from, &rel)?;
        let dst = crate::safe_path(to, &rel)?;
        std::fs::create_dir_all(dst.parent().expect("has a parent")).map_err(|e| io(dst.display(), e))?;
        std::fs::copy(&src, &dst).map_err(|e| io(src.display(), e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{release, tmp};
    use crate::SigningKey;

    #[test]
    fn install_update_and_roll_back() {
        let (key, _) = SigningKey::generate().unwrap();
        let trusted = [key.public()];
        let root = tmp("root");
        let inst = Installer::new(&root, None);
        assert!(inst.rollback(&trusted, "admin", 1).unwrap_err().to_string().contains("no previous"));

        inst.install(&release("1.0.0", &key), &trusted, "admin", false, 10).unwrap();
        let (m, files) = inst.current(&trusted).unwrap();
        assert_eq!(m.version, "1.0.0");
        assert_eq!(std::fs::read_to_string(files.join("bin/skywin-core.exe")).unwrap(), "core 1.0.0");

        // The same version again, or an older one, is refused.
        assert!(inst.install(&release("1.0.0", &key), &trusted, "admin", false, 11).is_err());
        inst.install(&release("1.1.0", &key), &trusted, "admin", false, 20).unwrap();
        let older = inst.install(&release("1.0.5", &key), &trusted, "admin", false, 21).unwrap_err().to_string();
        assert!(older.contains("older"), "{older}");
        let st = inst.state().unwrap();
        assert_eq!((st.current.as_deref(), st.previous.as_deref()), (Some("1.1.0"), Some("1.0.0")));

        // Roll back, then forward again: each swaps current and previous.
        assert_eq!(inst.rollback(&trusted, "admin", 30).unwrap(), "1.0.0");
        assert_eq!(inst.current(&trusted).unwrap().0.version, "1.0.0");
        assert_eq!(inst.rollback(&trusted, "admin", 31).unwrap(), "1.1.0");

        // A third version: the oldest is removed, the previous kept.
        inst.install(&release("1.2.0", &key), &trusted, "admin", false, 40).unwrap();
        assert!(!inst.version_dir("1.0.0").exists());
        assert!(inst.version_dir("1.1.0").exists());
        let st = inst.state().unwrap();
        let events: Vec<(&str, &str)> = st.history.iter().map(|e| (e.event.as_str(), e.version.as_str())).collect();
        assert_eq!(events, [("install", "1.0.0"), ("install", "1.1.0"), ("rollback", "1.0.0"), ("rollback", "1.1.0"), ("install", "1.2.0")]);
        assert_eq!(st.history[1].from.as_deref(), Some("1.0.0"));
        assert_eq!(st.history[1].key_id, Some(key.public().id()));
    }

    #[test]
    fn nothing_unsigned_or_damaged_is_installed_or_rolled_back_to() {
        let (key, _) = SigningKey::generate().unwrap();
        let (other, _) = SigningKey::generate().unwrap();
        let trusted = [key.public()];
        let root = tmp("root");
        let inst = Installer::new(&root, None);
        assert!(matches!(inst.install(&release("1.0.0", &other), &trusted, "admin", false, 1), Err(ReleaseError::BadSignature)));
        assert_eq!(inst.state().unwrap(), State::default(), "nothing changed");
        inst.install(&release("1.0.0", &key), &trusted, "admin", false, 2).unwrap();
        inst.install(&release("1.1.0", &key), &trusted, "admin", false, 3).unwrap();
        // The kept previous version was changed on disk: rollback refuses it.
        std::fs::write(inst.version_dir("1.0.0").join("files/web/index.html"), "changed").unwrap();
        assert!(matches!(inst.rollback(&trusted, "admin", 4), Err(ReleaseError::Tampered(_))));
        assert_eq!(inst.state().unwrap().current.as_deref(), Some("1.1.0"));
        // A damaged current version is reported, not run.
        std::fs::remove_file(inst.version_dir("1.1.0").join("files/bin/skywin-core.exe")).unwrap();
        assert!(inst.current(&trusted).is_err());
    }

    #[test]
    fn nothing_is_installed_while_the_core_runs() {
        let (key, _) = SigningKey::generate().unwrap();
        let trusted = [key.public()];
        let root = tmp("root");
        let lock = root.join("core.lock");
        let inst = Installer::new(&root, Some(&lock));
        assert!(!core_running(&lock), "no lock file: no core");
        let held = std::fs::File::create(&lock).unwrap();
        held.lock().unwrap();
        assert!(core_running(&lock));
        let e = inst.install(&release("1.0.0", &key), &trusted, "admin", false, 1).unwrap_err().to_string();
        assert!(e.contains("core is running"), "{e}");
        assert!(inst.rollback(&trusted, "admin", 1).unwrap_err().to_string().contains("core is running"));
        drop(held);
        assert!(!core_running(&lock));
        inst.install(&release("1.0.0", &key), &trusted, "admin", false, 2).unwrap();
    }
}
