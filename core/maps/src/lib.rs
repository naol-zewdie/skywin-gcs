//! Offline map packages, one per operating area (NF-05, ADR 0004, plan section 14).
//!
//! A map package is a signed package like a software release (`skywin-release`), with its own
//! format name so neither can be installed as the other:
//!
//! ```text
//! <area>-<version>/
//!   manifest.json, manifest.sig
//!   files/map.json            area id and name, bounds, zooms, attribution, elevation tiles
//!   files/tiles.pmtiles       raster imagery (PNG, JPEG or WebP), PMTiles v3
//!   files/elevation/*.hgt     SRTM-style elevation for the area (optional)
//! ```
//!
//! `skywin-maps build` makes one from a folder of z/x/y tiles (what GDAL and most tilers
//! write) and the area's `.hgt` files. An admin installs it with `skywin-core maps install`
//! while the core is stopped; each area keeps its previous version for rollback, as software
//! does. The core loads every installed area at start-up, checks each against its signature,
//! serves the tiles to the stations and uses them in mission validation: a route outside every
//! installed area, or with no elevation, is reported, never assumed fine.

pub mod pmtiles;
pub mod synth;

use serde::{Deserialize, Serialize};
use skywin_release::install::{Installer, State};
use skywin_release::{Manifest, PublicKey, ReleaseError};
use std::path::{Path, PathBuf};

pub const FORMAT: &str = "skywin-map";
pub const MAP_JSON: &str = "map.json";
pub const TILES: &str = "tiles.pmtiles";
pub const ELEVATION: &str = "elevation";

/// `files/map.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MapInfo {
    /// Short id: lower-case letters, digits and dashes (`addis-east`).
    pub area: String,
    /// Name shown to operators.
    pub name: String,
    /// West, south, east, north in degrees, from the tiles.
    pub bounds: [f64; 4],
    pub min_zoom: u8,
    pub max_zoom: u8,
    /// A point is inside the area when the tile holding it exists at this zoom.
    pub coverage_zoom: u8,
    /// png, jpeg or webp.
    pub tile_type: String,
    /// Credit for the imagery, shown on the map.
    pub attribution: String,
    /// Elevation tiles in `elevation/`, like `N08E038.hgt`.
    #[serde(default)]
    pub elevation: Vec<String>,
    pub built_utc_ms: u64,
}

pub fn valid_area_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') && !id.starts_with('-')
}

/// What `skywin-maps build` needs.
pub struct BuildOptions<'a> {
    /// Folder of `<z>/<x>/<y>.<png|jpg|webp>` tiles.
    pub tiles_dir: &'a Path,
    /// The tiles count y up from the south (TMS, GDAL's default) instead of down (XYZ).
    pub tms: bool,
    /// Folder of `.hgt` elevation tiles to include.
    pub elevation_dir: Option<&'a Path>,
    pub area: &'a str,
    pub name: &'a str,
    pub version: &'a str,
    pub attribution: &'a str,
    /// Default: the highest zoom in the tiles.
    pub coverage_zoom: Option<u8>,
}

/// One tile: zoom, x, y (XYZ rows) and its image bytes.
type Tile = (u8, u32, u32, Vec<u8>);

fn read_tiles(dir: &Path, tms: bool) -> Result<(pmtiles::TileType, Vec<Tile>), String> {
    let list = |d: &Path| -> Result<Vec<(String, PathBuf)>, String> {
        let mut v = Vec::new();
        for e in std::fs::read_dir(d).map_err(|e| format!("{}: {e}", d.display()))? {
            let e = e.map_err(|e| format!("{}: {e}", d.display()))?;
            v.push((e.file_name().to_string_lossy().into_owned(), e.path()));
        }
        Ok(v)
    };
    let mut kind: Option<pmtiles::TileType> = None;
    let mut tiles = Vec::new();
    for (zs, zp) in list(dir)? {
        let Ok(z) = zs.parse::<u8>() else { continue };
        if !zp.is_dir() || z > pmtiles::MAX_ZOOM {
            continue;
        }
        for (xs, xp) in list(&zp)? {
            let Ok(x) = xs.parse::<u32>() else { continue };
            for (ys, yp) in list(&xp)? {
                let Some((stem, ext)) = ys.rsplit_once('.') else { continue };
                let Ok(y) = stem.parse::<u32>() else { continue };
                let Some(t) = pmtiles::TileType::from_extension(ext) else { continue };
                if kind.is_some_and(|k| k != t) {
                    return Err(format!("{}: tiles must all be one image type", yp.display()));
                }
                kind = Some(t);
                let n = 1u32 << z;
                if x >= n || y >= n {
                    return Err(format!("{}: outside zoom {z}", yp.display()));
                }
                let y = if tms { n - 1 - y } else { y };
                tiles.push((z, x, y, std::fs::read(&yp).map_err(|e| format!("{}: {e}", yp.display()))?));
            }
        }
    }
    let kind = kind.ok_or_else(|| format!("{}: no <z>/<x>/<y>.png, .jpg or .webp tiles", dir.display()))?;
    Ok((kind, tiles))
}

/// An `.hgt` name like `N08E038.hgt`, and a size that is a 1201² or 3601² tile.
fn check_hgt(name: &str, size: u64) -> Result<(), String> {
    let b = name.as_bytes();
    let ok_name = name.len() == 11
        && name.to_ascii_lowercase().ends_with(".hgt")
        && matches!(b[0].to_ascii_uppercase(), b'N' | b'S')
        && matches!(b[3].to_ascii_uppercase(), b'E' | b'W')
        && name[1..3].bytes().all(|c| c.is_ascii_digit())
        && name[4..7].bytes().all(|c| c.is_ascii_digit());
    if !ok_name {
        return Err(format!("{name}: not an elevation tile name like N08E038.hgt"));
    }
    if size != 1201 * 1201 * 2 && size != 3601 * 3601 * 2 {
        return Err(format!("{name}: {size} bytes is neither a 1201 × 1201 nor a 3601 × 3601 tile"));
    }
    Ok(())
}

/// Build the unsigned contents of a package into `stage` (which must not exist).
pub fn stage(o: &BuildOptions, stage: &Path, now_utc_ms: u64) -> Result<MapInfo, String> {
    if !valid_area_id(o.area) {
        return Err(format!("area id {:?}: use lower-case letters, digits and dashes", o.area));
    }
    if o.name.trim().is_empty() {
        return Err("give the area a name".into());
    }
    if o.attribution.trim().is_empty() {
        return Err("give the imagery's attribution (who made it and its licence)".into());
    }
    if stage.exists() {
        return Err(format!("{} already exists", stage.display()));
    }
    let (kind, tiles) = read_tiles(o.tiles_dir, o.tms)?;
    std::fs::create_dir_all(stage).map_err(|e| format!("{}: {e}", stage.display()))?;
    let meta = serde_json::json!({ "name": o.name, "attribution": o.attribution, "area": o.area, "version": o.version });
    let h = pmtiles::write(&stage.join(TILES), kind, tiles, &meta)?;
    let coverage_zoom = o.coverage_zoom.unwrap_or(h.max_zoom);
    if !(h.min_zoom..=h.max_zoom).contains(&coverage_zoom) {
        return Err(format!("coverage zoom {coverage_zoom} is outside the tiles' zooms {}–{}", h.min_zoom, h.max_zoom));
    }
    let mut elevation = Vec::new();
    if let Some(dir) = o.elevation_dir {
        std::fs::create_dir_all(stage.join(ELEVATION)).map_err(|e| e.to_string())?;
        for e in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let e = e.map_err(|e| e.to_string())?;
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.to_ascii_lowercase().ends_with(".hgt") {
                continue;
            }
            check_hgt(&name, e.metadata().map_err(|e| e.to_string())?.len())?;
            std::fs::copy(e.path(), stage.join(ELEVATION).join(&name)).map_err(|e| format!("{name}: {e}"))?;
            elevation.push(name);
        }
        if elevation.is_empty() {
            return Err(format!("{}: no .hgt elevation tiles", dir.display()));
        }
        elevation.sort();
    }
    let info = MapInfo {
        area: o.area.into(),
        name: o.name.trim().into(),
        bounds: h.bounds,
        min_zoom: h.min_zoom,
        max_zoom: h.max_zoom,
        coverage_zoom,
        tile_type: kind.name().into(),
        attribution: o.attribution.trim().into(),
        elevation,
        built_utc_ms: now_utc_ms,
    };
    std::fs::write(stage.join(MAP_JSON), serde_json::to_vec_pretty(&info).expect("serialisable")).map_err(|e| e.to_string())?;
    Ok(info)
}

/// Stage and sign a package at `out`.
pub fn build(o: &BuildOptions, key: &skywin_release::SigningKey, out: &Path, now_utc_ms: u64) -> Result<(MapInfo, Manifest), String> {
    let staging = out.with_extension("staging");
    let _ = std::fs::remove_dir_all(&staging);
    let info = stage(o, &staging, now_utc_ms)?;
    let m = skywin_release::pack_as(FORMAT, &[MAP_JSON, TILES], &staging, o.version, None, key, out, now_utc_ms).map_err(|e| e.to_string());
    let _ = std::fs::remove_dir_all(&staging);
    Ok((info, m?))
}

fn read_info(files: &Path) -> Result<MapInfo, String> {
    let p = files.join(MAP_JSON);
    let info: MapInfo = serde_json::from_slice(&std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?).map_err(|e| format!("{}: {e}", p.display()))?;
    if !valid_area_id(&info.area) {
        return Err(format!("{}: bad area id {:?}", p.display(), info.area));
    }
    if info.min_zoom > info.max_zoom || info.max_zoom > pmtiles::MAX_ZOOM || !(info.min_zoom..=info.max_zoom).contains(&info.coverage_zoom) {
        return Err(format!("{}: zooms {}–{} (coverage {}) are not valid", p.display(), info.min_zoom, info.max_zoom, info.coverage_zoom));
    }
    Ok(info)
}

/// Verify a package and read what area it is for (nothing is installed).
pub fn inspect(pkg: &Path, trusted: &[PublicKey]) -> Result<(MapInfo, Manifest), String> {
    let m = skywin_release::verify_as(FORMAT, pkg, trusted).map_err(|e| e.to_string())?;
    let info = read_info(&pkg.join(skywin_release::FILES))?;
    pmtiles::Reader::open(&pkg.join(skywin_release::FILES).join(TILES))?;
    Ok((info, m))
}

fn installer(maps_dir: &Path, area: &str, core_lock: Option<&Path>) -> Installer {
    Installer::new(&maps_dir.join(area), core_lock).for_format(FORMAT)
}

/// Install a package into `<maps_dir>/<area>/`; that area's current version is kept for rollback.
pub fn install(maps_dir: &Path, pkg: &Path, trusted: &[PublicKey], by: &str, allow_older: bool, now_utc_ms: u64) -> Result<(MapInfo, Manifest), String> {
    let (info, _) = inspect(pkg, trusted)?;
    let m = installer(maps_dir, &info.area, None).install(pkg, trusted, by, allow_older, now_utc_ms).map_err(|e| e.to_string())?;
    Ok((info, m))
}

/// Make an area's previous version current again.
pub fn rollback(maps_dir: &Path, area: &str, trusted: &[PublicKey], by: &str, now_utc_ms: u64) -> Result<String, String> {
    if !valid_area_id(area) || !maps_dir.join(area).is_dir() {
        return Err(format!("no map area {area:?} is installed"));
    }
    installer(maps_dir, area, None).rollback(trusted, by, now_utc_ms).map_err(|e| e.to_string())
}

/// Every area folder with its install state.
pub fn status(maps_dir: &Path) -> Result<Vec<(String, State)>, String> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(maps_dir) else { return Ok(out) };
    for e in rd.flatten() {
        let area = e.file_name().to_string_lossy().into_owned();
        if valid_area_id(&area) && e.path().join(skywin_release::install::STATE).is_file() {
            out.push((area.clone(), installer(maps_dir, &area, None).state().map_err(|e: ReleaseError| e.to_string())?));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// One installed, verified area.
#[derive(Debug)]
pub struct Area {
    pub info: MapInfo,
    pub version: String,
    pub key_id: String,
    pub tiles: pmtiles::Reader,
    /// Folder of the area's `.hgt` tiles, if it has elevation.
    pub elevation_dir: Option<PathBuf>,
}

impl Area {
    /// Whether the point lies inside this area's imagery.
    pub fn covers(&self, lat: f64, lon: f64) -> bool {
        let z = self.info.coverage_zoom;
        pmtiles::tile_at(lat, lon, z).is_some_and(|(x, y)| self.tiles.has(z, x, y).unwrap_or(false))
    }
}

/// Every area installed on this station.
#[derive(Debug, Default)]
pub struct InstalledMaps {
    pub areas: Vec<Area>,
}

impl InstalledMaps {
    /// Load and verify every installed area. A damaged or unsigned area stops the load: the
    /// admin rolls it back or removes it, rather than the station flying with a map it cannot
    /// trust. No folder means no maps.
    pub fn load(maps_dir: &Path, trusted: &[PublicKey]) -> Result<Self, String> {
        let mut areas = Vec::new();
        for (area, st) in status(maps_dir)? {
            if st.current.is_none() {
                continue;
            }
            let (m, files) = installer(maps_dir, &area, None).current(trusted).map_err(|e| format!("map area {area}: {e}"))?;
            let info = read_info(&files).map_err(|e| format!("map area {area}: {e}"))?;
            if info.area != area {
                return Err(format!("map area {area}: its map.json names {:?}", info.area));
            }
            let tiles = pmtiles::Reader::open(&files.join(TILES)).map_err(|e| format!("map area {area}: {e}"))?;
            if tiles.header.tile_type.name() != info.tile_type {
                return Err(format!("map area {area}: map.json says {} tiles, the archive holds {}", info.tile_type, tiles.header.tile_type.name()));
            }
            let elevation_dir = (!info.elevation.is_empty()).then(|| files.join(ELEVATION));
            areas.push(Area { info, version: m.version, key_id: m.key_id, tiles, elevation_dir });
        }
        Ok(Self { areas })
    }

    pub fn area(&self, id: &str) -> Option<&Area> {
        self.areas.iter().find(|a| a.info.area == id)
    }

    /// The first installed area covering the point.
    pub fn covering(&self, lat: f64, lon: f64) -> Option<&Area> {
        self.areas.iter().find(|a| a.covers(lat, lon))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "skywin-maps-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn opts<'a>(tiles: &'a Path, elev: Option<&'a Path>, version: &'a str) -> BuildOptions<'a> {
        BuildOptions { tiles_dir: tiles, tms: false, elevation_dir: elev, area: "demo-east", name: "Demo east", version, attribution: "Synthetic test imagery", coverage_zoom: None }
    }

    #[test]
    fn a_built_package_installs_loads_covers_and_rolls_back() {
        let (key, _) = skywin_release::SigningKey::generate().unwrap();
        let trusted = [key.public()];
        let src = tmp("src");
        // About 1 km around a point near Addis Ababa, zooms 14 to 16.
        let n = synth::write_tiles(&src.join("tiles"), 8.9806, 38.7578, 1000.0, 14..=16).unwrap();
        assert!(n > 10, "{n} tiles");
        synth::write_hgt(&src.join("hgt"), 8, 38, |_, _| 2340).unwrap();

        let out = tmp("out");
        let (info, m) = build(&opts(&src.join("tiles"), Some(&src.join("hgt")), "1.0.0"), &key, &out.join("demo-east-1.0.0"), 5).unwrap();
        assert_eq!((info.min_zoom, info.max_zoom, info.coverage_zoom), (14, 16, 16));
        assert_eq!(info.elevation, ["N08E038.hgt"]);
        assert_eq!(m.format, FORMAT);
        assert!(info.bounds[0] < 38.7578 && 38.7578 < info.bounds[2]);

        let maps = tmp("maps");
        install(&maps, &out.join("demo-east-1.0.0"), &trusted, "admin", false, 6).unwrap();
        let loaded = InstalledMaps::load(&maps, &trusted).unwrap();
        let a = loaded.area("demo-east").unwrap();
        assert_eq!(a.version, "1.0.0");
        assert!(a.elevation_dir.as_ref().unwrap().join("N08E038.hgt").is_file());
        assert!(loaded.covering(8.9806, 38.7578).is_some());
        assert!(loaded.covering(8.9806, 38.80).is_none(), "5 km east is outside");
        let (x, y) = pmtiles::tile_at(8.9806, 38.7578, 16).unwrap();
        assert!(a.tiles.tile(16, x, y).unwrap().unwrap().starts_with(b"\x89PNG"));

        // A second version, then back.
        let (_, _) = build(&opts(&src.join("tiles"), None, "1.1.0"), &key, &out.join("demo-east-1.1.0"), 7).unwrap();
        install(&maps, &out.join("demo-east-1.1.0"), &trusted, "admin", false, 8).unwrap();
        assert_eq!(InstalledMaps::load(&maps, &trusted).unwrap().area("demo-east").unwrap().version, "1.1.0");
        assert_eq!(rollback(&maps, "demo-east", &trusted, "admin", 9).unwrap(), "1.0.0");
        assert_eq!(InstalledMaps::load(&maps, &trusted).unwrap().area("demo-east").unwrap().version, "1.0.0");
    }

    #[test]
    fn untrusted_or_damaged_maps_are_refused() {
        let (key, _) = skywin_release::SigningKey::generate().unwrap();
        let (other, _) = skywin_release::SigningKey::generate().unwrap();
        let src = tmp("src2");
        synth::write_tiles(&src.join("tiles"), 8.98, 38.75, 300.0, 15..=15).unwrap();
        let out = tmp("out2").join("p");
        build(&opts(&src.join("tiles"), None, "1.0.0"), &key, &out, 1).unwrap();
        let maps = tmp("maps2");
        assert!(install(&maps, &out, &[other.public()], "admin", false, 1).unwrap_err().contains("signature"));
        install(&maps, &out, &[key.public()], "admin", false, 1).unwrap();
        // A changed tile file after install stops the load.
        let installed = maps.join("demo-east/versions/1.0.0/files").join(TILES);
        let mut b = std::fs::read(&installed).unwrap();
        let last = b.len() - 1;
        b[last] ^= 0xff;
        std::fs::write(&installed, b).unwrap();
        assert!(InstalledMaps::load(&maps, &[key.public()]).unwrap_err().contains("changed"));
        // Nothing installed is not an error.
        assert!(InstalledMaps::load(&tmp("none"), &[key.public()]).unwrap().areas.is_empty());
    }

    #[test]
    fn build_inputs_are_checked() {
        let src = tmp("src3");
        let tiles = src.join("tiles");
        let o = |area| BuildOptions { area, ..opts(&tiles, None, "1.0.0") };
        assert!(stage(&o("Bad Area"), &src.join("s1"), 0).unwrap_err().contains("area id"));
        assert!(stage(&o("ok"), &src.join("s2"), 0).is_err(), "no tiles folder");
        synth::write_tiles(&tiles, 8.98, 38.75, 200.0, 15..=15).unwrap();
        std::fs::write(tiles.join("15").join("x.jpg"), b"").unwrap();
        let first_x = std::fs::read_dir(tiles.join("15")).unwrap().flatten().find(|e| e.path().is_dir()).unwrap().path();
        std::fs::write(first_x.join("1.jpg"), b"jpeg").unwrap();
        assert!(stage(&o("ok"), &src.join("s3"), 0).unwrap_err().contains("one image type"));
        assert!(check_hgt("N08E038.hgt", 1201 * 1201 * 2).is_ok());
        assert!(check_hgt("N08E038.hgt", 10).is_err());
        assert!(check_hgt("hill.hgt", 1201 * 1201 * 2).is_err());
    }
}
