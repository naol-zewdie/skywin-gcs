//! Per-aircraft signing keys on a station (plan section 11, SE-03): one key per aircraft,
//! generated here, stored encrypted, with a recorded history.
//!
//! A new key starts **pending**: generated, not yet on the aircraft. The core keeps signing
//! with the **active** key until the aircraft shows it holds the new one (its own frames carry
//! valid signatures with it), or an admin confirms by hand. The replaced key goes to the
//! history with the reason for the rotation. Key bytes never leave the file unsealed; only
//! key ids (a hash prefix) appear in logs, records and the audit log.

use crate::frame::Key;
use crate::seal::{SealError, Sealer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

const FORMAT: &str = "skywin-signing-keys";
const CHECK: &[u8] = b"skywin signing key file check";

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Seal(#[from] SealError),
    #[error("signing key file {path}: {msg}")]
    File { path: String, msg: String },
    #[error("{0}")]
    Refused(String),
}

/// How the key file is protected.
#[derive(Debug, Clone, PartialEq)]
pub enum Protect {
    /// Windows data protection for the core's account.
    Os,
    /// A passphrase (from an environment variable; never in the config).
    Passphrase(String),
}

/// Metadata of one key (never the key itself).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KeyMeta {
    pub id: String,
    pub created_utc_ms: u64,
    pub created_by: String,
    /// When the aircraft was seen holding it (or an admin confirmed it), for the active key.
    #[serde(default)]
    pub loaded_utc_ms: Option<u64>,
    /// Why this key replaces the previous one, for a rotation.
    #[serde(default)]
    pub reason: Option<String>,
}

/// A key no longer in use.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Retired {
    #[serde(flatten)]
    pub key: KeyMeta,
    pub ended_utc_ms: u64,
    /// "replaced": it was active and a newer key took over; "discarded": it was pending and
    /// never confirmed on the aircraft.
    pub ended: String,
    pub end_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Sealed {
    #[serde(flatten)]
    meta: KeyMeta,
    sealed: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct AircraftEntry {
    active: Option<Sealed>,
    pending: Option<Sealed>,
    #[serde(default)]
    history: Vec<Retired>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KeyFile {
    format: String,
    version: u32,
    /// "os" or "passphrase".
    protect: String,
    /// Argon2id salt for a passphrase, hex.
    #[serde(default)]
    salt: Option<String>,
    /// A known value sealed with the file's protection, to tell a wrong passphrase from damage.
    check: String,
    aircraft: BTreeMap<u8, AircraftEntry>,
}

/// One aircraft's keys in memory.
#[derive(Default)]
struct Open {
    active: Option<Zeroizing<Key>>,
    pending: Option<Zeroizing<Key>>,
}

/// Summary of one aircraft's keys for admin pages and the CLI.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AircraftKeys {
    pub aircraft: u8,
    pub active: Option<KeyMeta>,
    pub pending: Option<KeyMeta>,
    pub history: Vec<Retired>,
}

pub struct KeyStore {
    path: PathBuf,
    sealer: Sealer,
    file: KeyFile,
    open: HashMap<u8, Open>,
}

impl std::fmt::Debug for KeyStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyStore").field("path", &self.path).field("aircraft", &self.file.aircraft.keys().collect::<Vec<_>>()).finish()
    }
}

/// The id shown for a key: the first 8 bytes of its SHA-256, in hex. It identifies the key
/// without revealing it.
pub fn key_id(key: &Key) -> String {
    hex::encode(&Sha256::digest(key)[..8])
}

fn random_key() -> Result<Zeroizing<Key>, StoreError> {
    let mut k = Zeroizing::new([0u8; 32]);
    getrandom::getrandom(k.as_mut()).map_err(|e| StoreError::Refused(format!("no random source: {e}")))?;
    if k.iter().all(|b| *b == 0) {
        // An all-zero key means "signing off" in MAVLink; never hand one out.
        return random_key();
    }
    Ok(k)
}

impl KeyStore {
    /// Open the key file, or create an empty one. A wrong passphrase, another machine's file
    /// or a damaged key refuses to open: the station must not guess which keys it holds.
    pub fn open(path: &Path, protect: Protect) -> Result<Self, StoreError> {
        let err = |msg: String| StoreError::File { path: path.display().to_string(), msg };
        if !path.exists() {
            let salt = match &protect {
                Protect::Passphrase(_) => {
                    let mut s = [0u8; 16];
                    getrandom::getrandom(&mut s).map_err(|e| err(e.to_string()))?;
                    Some(hex::encode(s))
                }
                Protect::Os => None,
            };
            let sealer = sealer_for(&protect, salt.as_deref())?;
            let file = KeyFile {
                format: FORMAT.into(),
                version: 1,
                protect: protect_name(&protect).into(),
                salt,
                check: hex::encode(sealer.seal(CHECK)?),
                aircraft: BTreeMap::new(),
            };
            let s = Self { path: path.to_path_buf(), sealer, file, open: HashMap::new() };
            s.save()?;
            return Ok(s);
        }
        let text = std::fs::read_to_string(path).map_err(|e| err(e.to_string()))?;
        let file: KeyFile = serde_json::from_str(&text).map_err(|e| err(e.to_string()))?;
        if file.format != FORMAT || file.version != 1 {
            return Err(err(format!("not a version 1 {FORMAT} file")));
        }
        if file.protect != protect_name(&protect) {
            return Err(err(format!("the file is protected by '{}', but the config says '{}'", file.protect, protect_name(&protect))));
        }
        let sealer = sealer_for(&protect, file.salt.as_deref())?;
        let check = hex::decode(&file.check).map_err(|e| err(e.to_string()))?;
        if sealer.open(&check)?.as_slice() != CHECK {
            return Err(SealError::Open.into());
        }
        let mut open = HashMap::new();
        for (aircraft, e) in &file.aircraft {
            let unseal = |s: &Option<Sealed>| -> Result<Option<Zeroizing<Key>>, StoreError> {
                let Some(s) = s else { return Ok(None) };
                let bytes = sealer.open(&hex::decode(&s.sealed).map_err(|e| err(e.to_string()))?)?;
                let key: Key = bytes.as_slice().try_into().map_err(|_| err(format!("aircraft {aircraft}: key {} is not 32 bytes", s.meta.id)))?;
                if key_id(&key) != s.meta.id {
                    return Err(err(format!("aircraft {aircraft}: key {} does not match its id", s.meta.id)));
                }
                Ok(Some(Zeroizing::new(key)))
            };
            open.insert(*aircraft, Open { active: unseal(&e.active)?, pending: unseal(&e.pending)? });
        }
        Ok(Self { path: path.to_path_buf(), sealer, file, open })
    }

    fn save(&self) -> Result<(), StoreError> {
        let err = |msg: String| StoreError::File { path: self.path.display().to_string(), msg };
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| err(e.to_string()))?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(&self.file).map_err(|e| err(e.to_string()))?;
        std::fs::write(&tmp, text).map_err(|e| err(e.to_string()))?;
        std::fs::rename(&tmp, &self.path).map_err(|e| err(e.to_string()))
    }

    fn seal(&self, key: &Key, meta: KeyMeta) -> Result<Sealed, StoreError> {
        Ok(Sealed { meta, sealed: hex::encode(self.sealer.seal(key)?) })
    }

    /// The first key for an aircraft. It is pending until loaded onto the aircraft.
    pub fn generate(&mut self, aircraft: u8, by: &str, now_ms: u64) -> Result<KeyMeta, StoreError> {
        let e = self.file.aircraft.get(&aircraft);
        if e.is_some_and(|e| e.active.is_some()) {
            return Err(StoreError::Refused(format!("aircraft {aircraft} already has a key; rotate it instead")));
        }
        if e.is_some_and(|e| e.pending.is_some()) {
            return Err(StoreError::Refused(format!("aircraft {aircraft} already has a key waiting to be loaded")));
        }
        self.new_pending(aircraft, by, None, now_ms)
    }

    /// A new key to replace the active one (key rotation; for example after a lost laptop).
    /// A pending key not yet loaded is discarded.
    pub fn rotate(&mut self, aircraft: u8, by: &str, reason: &str, now_ms: u64) -> Result<KeyMeta, StoreError> {
        if !self.file.aircraft.get(&aircraft).is_some_and(|e| e.active.is_some()) {
            return Err(StoreError::Refused(format!("aircraft {aircraft} has no key to rotate; generate one")));
        }
        self.new_pending(aircraft, by, Some(reason.to_string()), now_ms)
    }

    fn new_pending(&mut self, aircraft: u8, by: &str, reason: Option<String>, now_ms: u64) -> Result<KeyMeta, StoreError> {
        let key = random_key()?;
        let meta = KeyMeta { id: key_id(&key), created_utc_ms: now_ms, created_by: by.into(), loaded_utc_ms: None, reason };
        let sealed = self.seal(&key, meta.clone())?;
        let e = self.file.aircraft.entry(aircraft).or_default();
        if let Some(old) = e.pending.take() {
            e.history.push(Retired {
                key: old.meta,
                ended_utc_ms: now_ms,
                ended: "discarded".into(),
                end_reason: Some("replaced before it was loaded".into()),
            });
        }
        e.pending = Some(sealed);
        self.open.entry(aircraft).or_default().pending = Some(key);
        self.save()?;
        Ok(meta)
    }

    /// The pending key is on the aircraft: it becomes the active key, and the old one goes to
    /// the history. `None` when there is no pending key.
    pub fn promote(&mut self, aircraft: u8, now_ms: u64) -> Result<Option<KeyMeta>, StoreError> {
        let Some(e) = self.file.aircraft.get_mut(&aircraft) else { return Ok(None) };
        let Some(mut p) = e.pending.take() else { return Ok(None) };
        p.meta.loaded_utc_ms = Some(now_ms);
        if let Some(old) = e.active.take() {
            e.history.push(Retired {
                key: old.meta,
                ended_utc_ms: now_ms,
                ended: "replaced".into(),
                end_reason: p.meta.reason.clone(),
            });
        }
        let meta = p.meta.clone();
        e.active = Some(p);
        let o = self.open.entry(aircraft).or_default();
        o.active = o.pending.take();
        self.save()?;
        Ok(Some(meta))
    }

    pub fn active(&self, aircraft: u8) -> Option<(&str, &Key)> {
        let id = self.file.aircraft.get(&aircraft)?.active.as_ref()?.meta.id.as_str();
        Some((id, self.open.get(&aircraft)?.active.as_deref()?))
    }

    pub fn pending(&self, aircraft: u8) -> Option<(&str, &Key)> {
        let id = self.file.aircraft.get(&aircraft)?.pending.as_ref()?.meta.id.as_str();
        Some((id, self.open.get(&aircraft)?.pending.as_deref()?))
    }

    /// Whether this station holds any key for the aircraft.
    pub fn has_keys(&self, aircraft: u8) -> bool {
        self.open.get(&aircraft).is_some_and(|o| o.active.is_some() || o.pending.is_some())
    }

    pub fn summary(&self) -> Vec<AircraftKeys> {
        self.file
            .aircraft
            .iter()
            .map(|(a, e)| AircraftKeys {
                aircraft: *a,
                active: e.active.as_ref().map(|s| s.meta.clone()),
                pending: e.pending.as_ref().map(|s| s.meta.clone()),
                history: e.history.clone(),
            })
            .collect()
    }

    pub fn aircraft(&self) -> Vec<u8> {
        self.file.aircraft.keys().copied().collect()
    }
}

fn protect_name(p: &Protect) -> &'static str {
    match p {
        Protect::Os => "os",
        Protect::Passphrase(_) => "passphrase",
    }
}

fn sealer_for(p: &Protect, salt: Option<&str>) -> Result<Sealer, StoreError> {
    match p {
        Protect::Os => Ok(Sealer::os()?),
        Protect::Passphrase(pw) => {
            let salt = hex::decode(salt.unwrap_or_default()).map_err(|e| StoreError::Refused(format!("bad salt: {e}")))?;
            if salt.len() < 16 {
                return Err(StoreError::Refused("the key file has no passphrase salt".into()));
            }
            Ok(Sealer::passphrase(pw, &salt)?)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PW: &str = "long enough passphrase";

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("skywin-keys-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d.join("keys.json")
    }

    #[test]
    fn generate_load_rotate_and_history() {
        let path = dir("cycle");
        let mut s = KeyStore::open(&path, Protect::Passphrase(PW.into())).unwrap();
        assert!(s.active(1).is_none() && !s.has_keys(1));
        let k1 = s.generate(1, "admin at base", 1_000).unwrap();
        assert_eq!(s.pending(1).unwrap().0, k1.id);
        assert!(s.active(1).is_none(), "pending until loaded");
        assert!(s.generate(1, "admin", 1_001).is_err(), "one pending key at a time");
        assert!(s.rotate(1, "admin", "x", 1_001).is_err(), "nothing to rotate yet");
        let p = s.promote(1, 2_000).unwrap().unwrap();
        assert_eq!(p.id, k1.id);
        assert_eq!(p.loaded_utc_ms, Some(2_000));
        assert_eq!(s.active(1).unwrap().0, k1.id);
        assert!(s.generate(1, "admin", 2_001).is_err(), "rotate instead");

        // Rotation: the old key stays active until the new one is on the aircraft.
        let k2 = s.rotate(1, "admin at base", "laptop SW-L2 lost", 3_000).unwrap();
        assert_eq!(s.active(1).unwrap().0, k1.id);
        // A second rotation before loading discards the first new key.
        let k3 = s.rotate(1, "admin at base", "laptop SW-L2 lost", 3_500).unwrap();
        assert_ne!(k2.id, k3.id);
        s.promote(1, 4_000).unwrap();
        assert_eq!(s.active(1).unwrap().0, k3.id);
        let h = &s.summary()[0].history;
        assert_eq!(h.len(), 2);
        assert_eq!((h[0].key.id.as_str(), h[0].ended.as_str()), (k2.id.as_str(), "discarded"));
        assert_eq!((h[1].key.id.as_str(), h[1].ended.as_str()), (k1.id.as_str(), "replaced"));
        assert_eq!(h[1].end_reason.as_deref(), Some("laptop SW-L2 lost"));
        let key = *s.active(1).unwrap().1;

        // Reopened: the same keys, from the encrypted file.
        drop(s);
        let s = KeyStore::open(&path, Protect::Passphrase(PW.into())).unwrap();
        assert_eq!(*s.active(1).unwrap().1, key);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&hex::encode(key)), "the key is never in the file in the clear");
        assert!(text.contains(&k3.id));
    }

    #[test]
    fn wrong_passphrase_or_protection_refuses_to_open() {
        let path = dir("wrong");
        let mut s = KeyStore::open(&path, Protect::Passphrase(PW.into())).unwrap();
        s.generate(2, "admin", 1).unwrap();
        drop(s);
        let e = KeyStore::open(&path, Protect::Passphrase("another long passphrase".into())).unwrap_err();
        assert!(e.to_string().contains("cannot be opened"), "{e}");
        if cfg!(windows) {
            let e = KeyStore::open(&path, Protect::Os).unwrap_err();
            assert!(e.to_string().contains("protected by 'passphrase'"), "{e}");
        }
        // A damaged key is refused, not skipped.
        let text = std::fs::read_to_string(&path).unwrap();
        let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let sealed = v["aircraft"]["2"]["pending"]["sealed"].as_str().unwrap().to_string();
        let mut b = hex::decode(sealed).unwrap();
        b[20] ^= 1;
        v["aircraft"]["2"]["pending"]["sealed"] = hex::encode(b).into();
        std::fs::write(&path, v.to_string()).unwrap();
        assert!(KeyStore::open(&path, Protect::Passphrase(PW.into())).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn os_protected_store() {
        let path = dir("os");
        let mut s = KeyStore::open(&path, Protect::Os).unwrap();
        let k = s.generate(3, "admin", 1).unwrap();
        drop(s);
        let s = KeyStore::open(&path, Protect::Os).unwrap();
        assert_eq!(s.pending(3).unwrap().0, k.id);
    }

    #[test]
    fn keys_are_random_and_ids_do_not_reveal_them() {
        let a = random_key().unwrap();
        let b = random_key().unwrap();
        assert_ne!(*a, *b);
        assert_eq!(key_id(&a).len(), 16);
        assert!(!hex::encode(*a).contains(&key_id(&a)));
    }
}
