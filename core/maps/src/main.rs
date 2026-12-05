//! `skywin-maps`: build and check offline map packages (NF-05). Run by whoever prepares maps
//! for an operating area, with the release key (or a map key the stations trust).

use clap::{Parser, Subcommand};
use skywin_maps::{build, inspect, synth, BuildOptions};
use skywin_release::{trusted_keys, SigningKey};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "skywin-maps", version, about = "Offline map packages for Skywin GCS stations")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Build a signed package from z/x/y tiles and optional .hgt elevation.
    Build {
        /// Folder of <z>/<x>/<y>.png|jpg|webp tiles (for example from gdal2tiles --xyz).
        #[arg(long)]
        tiles: PathBuf,
        /// The tiles count y from the south (gdal2tiles without --xyz).
        #[arg(long)]
        tms: bool,
        /// Folder of .hgt elevation tiles for the area.
        #[arg(long)]
        elevation: Option<PathBuf>,
        /// Area id: lower-case letters, digits, dashes.
        #[arg(long)]
        area: String,
        /// Name shown to operators.
        #[arg(long)]
        name: String,
        /// MAJOR.MINOR.PATCH; bump it for every rebuild of the area.
        #[arg(long)]
        version: String,
        /// Who made the imagery and under what licence; shown on the map.
        #[arg(long)]
        attribution: String,
        /// Zoom at which a tile must exist for a point to count as covered. Default: the highest.
        #[arg(long)]
        coverage_zoom: Option<u8>,
        /// Private key file (hex); or set SKYWIN_RELEASE_KEY to its contents.
        #[arg(long)]
        key: Option<PathBuf>,
        /// Package folder to write; must not exist.
        #[arg(long)]
        out: PathBuf,
    },
    /// Verify a package against trusted keys and show what it holds.
    Inspect {
        package: PathBuf,
        /// Folder of trusted public keys (*.pub).
        #[arg(long, default_value = "config/release-keys")]
        keys: PathBuf,
    },
    /// Write synthetic tiles and elevation around a point, for the simulation demo and
    /// training only. Never for flying.
    Demo {
        /// Folder to write tiles/ and elevation/ into.
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value_t = 8.9806)]
        lat: f64,
        #[arg(long, default_value_t = 38.7578)]
        lon: f64,
        /// Radius in metres.
        #[arg(long, default_value_t = 2500.0)]
        radius: f64,
    },
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().cmd {
        Cmd::Build { tiles, tms, elevation, area, name, version, attribution, coverage_zoom, key, out } => {
            let text = match key {
                Some(p) => std::fs::read_to_string(&p).map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?,
                None => std::env::var("SKYWIN_RELEASE_KEY").map_err(|_| anyhow::anyhow!("give --key or set SKYWIN_RELEASE_KEY"))?,
            };
            let key = SigningKey::from_hex(&text)?;
            let o = BuildOptions {
                tiles_dir: &tiles,
                tms,
                elevation_dir: elevation.as_deref(),
                area: &area,
                name: &name,
                version: &version,
                attribution: &attribution,
                coverage_zoom,
            };
            let (info, m) = build(&o, &key, &out, now()).map_err(anyhow::Error::msg)?;
            println!(
                "{} {} ({}): zoom {}–{}, {} files, elevation {}, signed by {}",
                info.area,
                m.version,
                info.name,
                info.min_zoom,
                info.max_zoom,
                m.files.len(),
                if info.elevation.is_empty() { "none".to_string() } else { info.elevation.join(", ") },
                m.key_id
            );
        }
        Cmd::Inspect { package, keys } => {
            let trusted = trusted_keys(&keys)?;
            let (info, m) = inspect(&package, &trusted).map_err(anyhow::Error::msg)?;
            println!("{}", serde_json::to_string_pretty(&info)?);
            println!("version {}, signed by {}, {} files, checked", m.version, m.key_id, m.files.len());
        }
        Cmd::Demo { out, lat, lon, radius } => {
            let n = synth::write_tiles(&out.join("tiles"), lat, lon, radius, 12..=17).map_err(anyhow::Error::msg)?;
            let hgt = synth::write_hgt(&out.join("elevation"), lat.floor() as i32, lon.floor() as i32, synth::demo_height).map_err(anyhow::Error::msg)?;
            println!("{n} synthetic tiles and {} in {} (demo only, never for flying)", hgt.display(), out.display());
        }
    }
    Ok(())
}
