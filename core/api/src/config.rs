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
    /// HTTP + WebSocket address for clients. Keep it on localhost unless the network is
    /// encrypted (TLS arrives in phase 4).
    pub listen: String,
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
}

fn default_grace() -> u64 { 15 }
fn default_templates() -> PathBuf { "config/templates".into() }
fn default_procedures() -> PathBuf { "config/procedures".into() }
fn default_px4_params() -> PathBuf { "config/px4-params".into() }
fn default_maintenance() -> PathBuf { "config/maintenance.yaml".into() }
fn default_true() -> bool { true }

impl Config {
    /// Load the YAML file; relative paths inside it are relative to the current directory
    /// (run the core from the repository or install root).
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("cannot read {}: {e}", path.display()))?;
        let cfg: Self = serde_yaml::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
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
}
