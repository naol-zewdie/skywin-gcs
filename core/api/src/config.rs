//! Station configuration (config/station.yaml).

use serde::Deserialize;
use skywin_alerts::AlertConfig;
use skywin_links::{LinkConfig, LinkTimings};
use skywin_vehicle::StaleAfter;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    /// Name of this field station, shown to clients and in records.
    pub station_name: String,
    /// HTTP + WebSocket address for clients. Anything other than localhost needs `tls`.
    pub listen: String,
    /// Certificate and key for HTTPS/WSS (SE-04). Required to listen beyond localhost.
    #[serde(default)]
    pub tls: Option<TlsConfig>,
    pub data_dir: PathBuf,
    #[serde(default)]
    pub users_file: Option<PathBuf>,
    pub tiers_file: PathBuf,
    #[serde(default = "default_templates")]
    pub templates_dir: PathBuf,
    #[serde(default = "default_procedures")]
    pub procedures_dir: PathBuf,
    #[serde(default)]
    pub mission_limits: skywin_missions::Limits,
    /// Versioned PX4 parameter mappings for the what-next engine (UI-02).
    #[serde(default = "default_px4_params")]
    pub px4_params_dir: PathBuf,
    /// Maintenance rules (DP-03).
    #[serde(default = "default_maintenance")]
    pub maintenance_file: PathBuf,
    /// FlightLens server for automatic log analysis (DP-02). Logs queue until it is reachable.
    #[serde(default)]
    pub flightlens: Option<skywin_sync::FlightLensConfig>,
    /// Operations server for records, logs and the audit log (phase 4). Optional: the station
    /// flies without it and catches up when it is reachable.
    #[serde(default)]
    pub ops_server: Option<skywin_sync::ops::OpsServerConfig>,
    /// The payloads' video (plan section 9). Optional: one payload, or a list with one entry
    /// per aircraft, each on its own UDP port.
    #[serde(default, deserialize_with = "crate::video::one_or_many")]
    pub video: Vec<crate::video::VideoConfig>,
    #[serde(default)]
    pub alerts: AlertConfig,
    /// Built pilot station to serve at `/` (optional).
    #[serde(default)]
    pub static_dir: Option<PathBuf>,
    #[serde(default = "default_grace")]
    pub authority_grace_s: u64,
    /// Lets external tools (QGroundControl) send anything through the router. Off for flying.
    #[serde(default)]
    pub maintenance_mode: bool,
    #[serde(default = "default_true")]
    pub record_sessions: bool,
    #[serde(default)]
    pub aircraft_names: HashMap<u8, String>,
    pub links: Vec<LinkConfig>,
    #[serde(default)]
    pub link_timings: LinkTimings,
    #[serde(default)]
    pub stale_after: StaleAfter,
    /// Public keys of the release signers this station trusts (`*.pub`, SE-05). An update is
    /// installed only if its package is signed by one of them.
    #[serde(default = "default_release_keys")]
    pub release_keys_dir: PathBuf,
    /// Offline map areas installed with `skywin-core maps install` (NF-05). Default:
    /// `<data_dir>/maps`.
    #[serde(default)]
    pub maps_dir: Option<PathBuf>,
    /// Public keys trusted for map packages. Default: `release_keys_dir`.
    #[serde(default)]
    pub map_keys_dir: Option<PathBuf>,
    /// MAVLink 2 message signing with per-aircraft keys (SE-03). Without it frames go unsigned.
    #[serde(default)]
    pub signing: Option<SigningConfig>,
    /// The signing key passphrase, when `signing.protect` is a passphrase: read from its
    /// environment variable at start-up (or given by a test). Never read from the config file.
    #[serde(skip)]
    pub signing_passphrase: Option<String>,
}

/// `signing:` in the station config.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct SigningConfig {
    /// The key file. Default: `<data_dir>/signing/keys.json`.
    #[serde(default)]
    pub keys_file: Option<PathBuf>,
    /// How the keys are protected at rest: `os` (Windows data protection for the core's
    /// account; the default) or `{passphrase_env: NAME}` (a passphrase of at least 12
    /// characters in that environment variable).
    #[serde(default)]
    pub protect: SigningProtect,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SigningProtect {
    #[default]
    Os,
    PassphraseEnv(String),
}

impl Config {
    /// The signing key file, when signing is configured.
    pub fn signing_keys_path(&self) -> Option<PathBuf> {
        let s = self.signing.as_ref()?;
        Some(s.keys_file.clone().unwrap_or_else(|| self.data_dir.join("signing").join("keys.json")))
    }

    /// Open the signing keys. A missing passphrase, a wrong one or a damaged file stops the
    /// core: it must not run guessing which keys it holds.
    pub fn open_signing_keys(&self) -> anyhow::Result<Option<skywin_signing::KeyStore>> {
        let (Some(s), Some(path)) = (&self.signing, self.signing_keys_path()) else { return Ok(None) };
        let protect = match &s.protect {
            SigningProtect::Os => skywin_signing::Protect::Os,
            SigningProtect::PassphraseEnv(var) => {
                let pw = match &self.signing_passphrase {
                    Some(p) => p.clone(),
                    None => std::env::var(var).map_err(|_| {
                        anyhow::anyhow!("signing: the key passphrase is not set; put it in the environment variable {var}")
                    })?,
                };
                skywin_signing::Protect::Passphrase(pw)
            }
        };
        Ok(Some(skywin_signing::KeyStore::open(&path, protect)?))
    }
}

/// PEM files for the station's TLS certificate (see `skywin-core tls self-signed`).
#[derive(Debug, Clone, Deserialize)]
pub struct TlsConfig {
    pub cert: PathBuf,
    pub key: PathBuf,
}

pub use skywin_tls::listen_is_local;

fn default_grace() -> u64 { 15 }
fn default_templates() -> PathBuf { "config/templates".into() }
fn default_procedures() -> PathBuf { "config/procedures".into() }
fn default_px4_params() -> PathBuf { "config/px4-params".into() }
fn default_maintenance() -> PathBuf { "config/maintenance.yaml".into() }
fn default_true() -> bool { true }
fn default_release_keys() -> PathBuf { "config/release-keys".into() }

impl Config {
    /// Load the YAML file; relative paths inside it are relative to the current directory
    /// (run the core from the repository or install root).
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("cannot read {}: {e}", path.display()))?;
        // Windows editors (Notepad, PowerShell 5) may start the file with a byte-order mark.
        let text = text.trim_start_matches('\u{feff}');
        let cfg: Self = serde_yaml::from_str(text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        if self.links.is_empty() {
            anyhow::bail!("no links configured");
        }
        let mut names: Vec<&str> = self.links.iter().map(|l| l.name.as_str()).collect();
        names.sort_unstable();
        if names.windows(2).any(|w| w[0] == w[1]) {
            anyhow::bail!("link names must be unique");
        }
        // Passwords, session tokens and commands never cross a network in the clear (SE-04).
        if self.tls.is_none() && !listen_is_local(&self.listen) {
            anyhow::bail!(
                "listen {} accepts connections from other machines, which needs tls (cert and key) in the station config; \
                 create a certificate with `skywin-core tls self-signed`, or listen on 127.0.0.1",
                self.listen
            );
        }
        if let Some(o) = &self.ops_server {
            o.validate()?;
        }
        crate::video::validate_all(&self.video)?;
        if let Some(f) = &self.flightlens {
            f.validate()?;
        }
        if !skywin_auth::valid_station(&self.station_name) {
            anyhow::bail!("station_name must be 1-32 letters, digits, '-' or '_'");
        }
        Ok(())
    }

    pub fn users_path(&self) -> PathBuf {
        self.users_file.clone().unwrap_or_else(|| self.data_dir.join("users.yaml"))
    }

    pub fn audit_path(&self) -> PathBuf {
        self.data_dir.join("audit.jsonl")
    }

    pub fn maps_dir(&self) -> PathBuf {
        self.maps_dir.clone().unwrap_or_else(|| self.data_dir.join("maps"))
    }

    pub fn map_keys_dir(&self) -> &std::path::Path {
        self.map_keys_dir.as_deref().unwrap_or(&self.release_keys_dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_config_is_valid() {
        let text = include_str!("../../../config/station.yaml");
        let cfg: Config = serde_yaml::from_str(text).unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.authority_grace_s, 15);
        assert!(!cfg.maintenance_mode);
    }

    #[test]
    fn network_listening_needs_tls() {
        let text = include_str!("../../../config/station.yaml");
        let mut cfg: Config = serde_yaml::from_str(text).unwrap();
        for local in ["127.0.0.1:8710", "[::1]:8710", "localhost:8710"] {
            cfg.listen = local.into();
            cfg.validate().unwrap();
        }
        for open in ["0.0.0.0:8710", "192.168.1.10:8710", "[::]:8710", "station.local:8710"] {
            cfg.listen = open.into();
            let e = cfg.validate().unwrap_err().to_string();
            assert!(e.contains("needs tls"), "{open}: {e}");
        }
        cfg.tls = Some(TlsConfig { cert: "c.pem".into(), key: "k.pem".into() });
        cfg.listen = "0.0.0.0:8710".into();
        cfg.validate().unwrap();
    }

    #[test]
    fn video_is_one_payload_or_a_list() {
        let base = include_str!("../../../config/station.yaml");
        let parse = |video: &str| serde_yaml::from_str::<Config>(&format!("{base}\n{video}"));
        assert!(parse("").unwrap().video.is_empty());
        assert!(parse("video:\n").unwrap().video.is_empty());
        let one = parse("video:\n  listen: 0.0.0.0:5600\n  hfov_deg: 40\n  vfov_deg: 30\n").unwrap();
        assert_eq!(one.video.len(), 1);
        assert_eq!(one.video[0].aircraft, 1);
        one.validate().unwrap();
        let two = parse(
            "video:\n  - {listen: 0.0.0.0:5600, aircraft: 1, hfov_deg: 40, vfov_deg: 30}\n  - {listen: 0.0.0.0:5601, aircraft: 2, hfov_deg: 60, vfov_deg: 34}\n",
        )
        .unwrap();
        assert_eq!(two.video.iter().map(|v| v.aircraft).collect::<Vec<_>>(), [1, 2]);
        two.validate().unwrap();
        // A mistake in a field names the field.
        let e = parse("video:\n  listen: 0.0.0.0:5600\n  hfov_deg: wide\n  vfov_deg: 30\n").unwrap_err().to_string();
        assert!(e.contains("hfov_deg") || e.contains("invalid type"), "{e}");
        // One camera per aircraft; one payload per port.
        let same_aircraft = parse(
            "video:\n  - {listen: 0.0.0.0:5600, aircraft: 1, hfov_deg: 40, vfov_deg: 30}\n  - {listen: 0.0.0.0:5601, aircraft: 1, hfov_deg: 40, vfov_deg: 30}\n",
        )
        .unwrap();
        assert!(same_aircraft.validate().unwrap_err().to_string().contains("more than one payload"));
        let same_port = parse(
            "video:\n  - {listen: 0.0.0.0:5600, aircraft: 1, hfov_deg: 40, vfov_deg: 30}\n  - {listen: 127.0.0.1:5600, aircraft: 2, hfov_deg: 40, vfov_deg: 30}\n",
        )
        .unwrap();
        assert!(same_port.validate().unwrap_err().to_string().contains("UDP port"));
    }
}
