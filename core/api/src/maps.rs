//! Offline maps on the station (NF-05): installing packages (`skywin-core maps`, run by an
//! admin with the core stopped, each install and rollback audited), loading them at start-up,
//! serving their tiles to the stations, and the ground they give mission validation.

use crate::config::Config;
use anyhow::Context;
use axum::extract::{Path as UrlPath, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use skywin_maps::InstalledMaps;
use skywin_missions::validate::Ground;
use skywin_proto::api::MapArea;
use skywin_recorder::{Actor, AuditLog};
use skywin_video::geo::Terrain;
use skywin_video::hgt::HgtTerrain;
use std::path::Path;
use std::sync::Arc;

/// Elevation error assumed for an area's `.hgt` tiles (1σ), as for `video.terrain.hgt`.
pub const ELEVATION_SIGMA_M: f64 = 10.0;

/// Load every installed area, checked against the trusted keys. Hashing large packages takes
/// a few seconds, so it runs off the async threads.
pub async fn load(cfg: &Config) -> anyhow::Result<(Arc<InstalledMaps>, StationGround)> {
    let dir = cfg.maps_dir();
    if skywin_maps::status(&dir).map_err(anyhow::Error::msg)?.is_empty() {
        return Ok((Arc::new(InstalledMaps::default()), StationGround::default()));
    }
    let keys = skywin_release::trusted_keys(cfg.map_keys_dir()).context("trusted map keys")?;
    let maps = tokio::task::spawn_blocking(move || InstalledMaps::load(&dir, &keys)).await?.map_err(anyhow::Error::msg)?;
    let maps = Arc::new(maps);
    let mut terrain = Vec::new();
    for a in &maps.areas {
        if let Some(d) = &a.elevation_dir {
            let d = d.clone();
            let t = tokio::task::spawn_blocking(move || HgtTerrain::load(&d, ELEVATION_SIGMA_M)).await?;
            terrain.push(t.map_err(|e| anyhow::anyhow!("map area {}: elevation: {e}", a.info.area))?);
        }
        tracing::info!(area = %a.info.area, version = %a.version, elevation = a.elevation_dir.is_some(), "offline map loaded");
    }
    Ok((maps.clone(), StationGround { maps, terrain }))
}

/// The installed maps as mission validation sees them.
#[derive(Default)]
pub struct StationGround {
    maps: Arc<InstalledMaps>,
    terrain: Vec<HgtTerrain>,
}

impl Ground for StationGround {
    fn map_areas(&self) -> Vec<String> {
        self.maps.areas.iter().map(|a| format!("{} {}", a.info.name, a.version)).collect()
    }
    fn map_at(&self, lat: f64, lon: f64) -> Option<String> {
        self.maps.covering(lat, lon).map(|a| format!("{} {}", a.info.name, a.version))
    }
    fn elevation_m(&self, lat: f64, lon: f64) -> Option<f64> {
        self.terrain.iter().find_map(|t| t.elevation_m(lat, lon))
    }
    fn elevation_sigma_m(&self) -> f64 {
        ELEVATION_SIGMA_M
    }
}

/// What the stations need to show the installed areas.
pub fn areas(maps: &InstalledMaps) -> Vec<MapArea> {
    maps.areas
        .iter()
        .map(|a| MapArea {
            area: a.info.area.clone(),
            name: a.info.name.clone(),
            version: a.version.clone(),
            bounds: a.info.bounds,
            min_zoom: a.info.min_zoom,
            max_zoom: a.info.max_zoom,
            attribution: a.info.attribution.clone(),
            elevation: a.elevation_dir.is_some(),
        })
        .collect()
}

/// `GET /maps/{area}/{z}/{x}/{y}`: one tile, or 404 where the area has none.
pub async fn tile(State(app): State<Arc<crate::App>>, UrlPath((area, z, x, y)): UrlPath<(String, u8, u32, String)>) -> Response {
    // MapLibre asks for "{y}"; allow an image extension too.
    let Ok(y) = y.split('.').next().unwrap_or("").parse::<u32>() else { return StatusCode::NOT_FOUND.into_response() };
    let maps = app.maps.clone();
    let found = tokio::task::spawn_blocking(move || {
        let a = maps.area(&area)?;
        let bytes = a.tiles.tile(z, x, y).ok().flatten()?;
        Some((a.tiles.header.tile_type.mime(), bytes))
    })
    .await
    .ok()
    .flatten();
    match found {
        // Installed tiles change only with a new version, which needs a core restart.
        Some((mime, bytes)) => ([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "max-age=3600")], bytes).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn actor(cfg: &Config, by: &str) -> Actor {
    Actor { username: by.into(), roles: "admin".into(), station: cfg.station_name.clone() }
}

fn stopped(cfg: &Config) -> anyhow::Result<std::fs::File> {
    std::fs::create_dir_all(&cfg.data_dir)?;
    crate::take_core_lock(&cfg.data_dir).map_err(|_| anyhow::anyhow!("the core is running: stop the station before installing or rolling back maps"))
}

/// Verify and install a map package; the area's current version is kept for rollback.
pub fn install(cfg: &Config, package: &Path, by: &str, allow_older: bool) -> anyhow::Result<(skywin_maps::MapInfo, skywin_release::Manifest)> {
    let keys = skywin_release::trusted_keys(cfg.map_keys_dir()).context("trusted map keys")?;
    let _lock = stopped(cfg)?;
    let mut audit = AuditLog::open(&cfg.audit_path()).context("audit log")?;
    let result = skywin_maps::install(&cfg.maps_dir(), package, &keys, by, allow_older, skywin_proto::time::utc_ms());
    let detail = match &result {
        Ok((info, m)) => serde_json::json!({ "event": "map_installed", "area": info.area, "version": m.version, "key": m.key_id }),
        Err(e) => serde_json::json!({ "event": "map_install_refused", "package": package.display().to_string(), "error": e }),
    };
    audit.append("maps", &actor(cfg, by), None, detail)?;
    result.map_err(anyhow::Error::msg)
}

/// Make an area's previous version current again.
pub fn rollback(cfg: &Config, area: &str, by: &str) -> anyhow::Result<String> {
    let keys = skywin_release::trusted_keys(cfg.map_keys_dir()).context("trusted map keys")?;
    let _lock = stopped(cfg)?;
    let mut audit = AuditLog::open(&cfg.audit_path()).context("audit log")?;
    let result = skywin_maps::rollback(&cfg.maps_dir(), area, &keys, by, skywin_proto::time::utc_ms());
    let detail = match &result {
        Ok(v) => serde_json::json!({ "event": "map_rolled_back", "area": area, "version": v }),
        Err(e) => serde_json::json!({ "event": "map_rollback_refused", "area": area, "error": e }),
    };
    audit.append("maps", &actor(cfg, by), None, detail)?;
    result.map_err(anyhow::Error::msg)
}

/// Every installed area with its current and previous versions.
pub fn status(cfg: &Config) -> anyhow::Result<Vec<(String, skywin_release::install::State)>> {
    skywin_maps::status(&cfg.maps_dir()).map_err(anyhow::Error::msg)
}
