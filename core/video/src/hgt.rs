//! Offline elevation from SRTM height tiles (`.hgt`), for the footprint and click-to-geolocate
//! (VI-02, VI-03) with no internet (NF-05).
//!
//! The format is plain: one file per 1° × 1° cell, named after its south-west corner
//! (`N08E038.hgt` covers 8°N..9°N, 38°E..39°E). It holds a square grid of 16-bit big-endian
//! signed heights in metres, row 0 at the northern edge, west to east: 1201 × 1201 samples
//! (3 arc-seconds, about 90 m) or 3601 × 3601 (1 arc-second, about 30 m). Neighbouring tiles
//! share their edge rows and columns. -32768 marks a void (no data). Heights are above the
//! EGM96 geoid, which is mean sea level for our purposes, the same datum as the aircraft's
//! AMSL altitude and the KLV sensor altitude.
//!
//! SRTM, NASADEM and the Copernicus GLO-30/90 DEMs are all available as `.hgt` tiles; the
//! operator installs the tiles for the operating area in one folder.

use crate::geo::Terrain;
use std::collections::HashMap;
use std::path::Path;

const VOID: i16 = -32768;

/// One tile: `n` × `n` heights, row 0 at the north edge.
struct Tile {
    n: usize,
    heights: Vec<i16>,
}

impl Tile {
    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let n = match bytes.len() {
            l if l == 1201 * 1201 * 2 => 1201,
            l if l == 3601 * 3601 * 2 => 3601,
            l => return Err(format!("{l} bytes is neither a 1201 × 1201 nor a 3601 × 3601 tile")),
        };
        let heights = bytes.as_chunks::<2>().0.iter().map(|b| i16::from_be_bytes(*b)).collect();
        Ok(Self { n, heights })
    }

    /// Bilinear height at fractional position within the tile (0..1 from the south-west).
    fn at(&self, fy: f64, fx: f64) -> Option<f64> {
        let last = (self.n - 1) as f64;
        let r = (1.0 - fy) * last;
        let c = fx * last;
        let (r0, c0) = ((r.floor() as usize).min(self.n - 2), (c.floor() as usize).min(self.n - 2));
        let (dr, dc) = (r - r0 as f64, c - c0 as f64);
        let h = |r: usize, c: usize| {
            let v = self.heights[r * self.n + c];
            (v != VOID).then_some(v as f64)
        };
        // A void anywhere in the cell makes the height unknown, rather than half-guessed.
        let (a, b, cc, d) = (h(r0, c0)?, h(r0, c0 + 1)?, h(r0 + 1, c0)?, h(r0 + 1, c0 + 1)?);
        Some(a * (1.0 - dr) * (1.0 - dc) + b * (1.0 - dr) * dc + cc * dr * (1.0 - dc) + d * dr * dc)
    }
}

/// The south-west corner (lat, lon) from a tile name such as `N08E038.hgt` or `s01w078.HGT`.
pub fn tile_corner(name: &str) -> Option<(i32, i32)> {
    let stem = name.strip_suffix(".hgt").or_else(|| name.strip_suffix(".HGT"))?;
    let b = stem.as_bytes();
    if b.len() != 7 {
        return None;
    }
    let sign = |c: u8, pos: u8, neg: u8| match c.to_ascii_uppercase() {
        c if c == pos => Some(1),
        c if c == neg => Some(-1),
        _ => None,
    };
    let lat: i32 = stem.get(1..3)?.parse().ok()?;
    let lon: i32 = stem.get(4..7)?.parse().ok()?;
    let (lat, lon) = (sign(b[0], b'N', b'S')? * lat, sign(b[3], b'E', b'W')? * lon);
    ((-90..90).contains(&lat) && (-180..180).contains(&lon)).then_some((lat, lon))
}

/// Every `.hgt` tile of a folder, loaded into memory (a 1 arc-second tile takes 26 MB).
pub struct HgtTerrain {
    tiles: HashMap<(i32, i32), Tile>,
    pub sigma_m: f64,
}

impl std::fmt::Debug for HgtTerrain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HgtTerrain").field("tiles", &self.corners()).field("sigma_m", &self.sigma_m).finish()
    }
}

impl HgtTerrain {
    /// Load the folder's tiles. Fails if the folder cannot be read, holds no tile, or a tile
    /// is malformed: a bad elevation model must not pass silently as "no data".
    pub fn load(dir: &Path, sigma_m: f64) -> Result<Self, String> {
        let mut tiles = HashMap::new();
        let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for e in entries {
            let e = e.map_err(|e| format!("{}: {e}", dir.display()))?;
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.to_ascii_lowercase().ends_with(".hgt") {
                continue;
            }
            let corner = tile_corner(&name).ok_or_else(|| format!("{name}: not a tile name like N08E038.hgt"))?;
            let bytes = std::fs::read(e.path()).map_err(|e| format!("{name}: {e}"))?;
            tiles.insert(corner, Tile::parse(&bytes).map_err(|m| format!("{name}: {m}"))?);
        }
        if tiles.is_empty() {
            return Err(format!("{}: no .hgt tiles", dir.display()));
        }
        Ok(Self { tiles, sigma_m })
    }

    /// The tiles held, as south-west corners, sorted.
    pub fn corners(&self) -> Vec<(i32, i32)> {
        let mut c: Vec<_> = self.tiles.keys().copied().collect();
        c.sort();
        c
    }
}

impl Terrain for HgtTerrain {
    fn elevation_m(&self, lat: f64, lon: f64) -> Option<f64> {
        if !lat.is_finite() || !lon.is_finite() {
            return None;
        }
        let (la, lo) = (lat.floor(), lon.floor());
        let (fy, fx) = (lat - la, lon - lo);
        let (la, lo) = (la as i32, lo as i32);
        if let Some(t) = self.tiles.get(&(la, lo)) {
            return t.at(fy, fx);
        }
        // On a tile's south or west edge the neighbour shares the samples: a point exactly on
        // the edge is also the north or east edge of the tile below or to the left.
        let alt = match (fy == 0.0, fx == 0.0) {
            (true, true) => vec![(la - 1, lo, 1.0, 0.0), (la, lo - 1, 0.0, 1.0), (la - 1, lo - 1, 1.0, 1.0)],
            (true, false) => vec![(la - 1, lo, 1.0, fx)],
            (false, true) => vec![(la, lo - 1, fy, 1.0)],
            _ => vec![],
        };
        alt.into_iter().find_map(|(a, o, y, x)| self.tiles.get(&(a, o)).and_then(|t| t.at(y, x)))
    }
    fn sigma_m(&self) -> f64 {
        self.sigma_m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1201 × 1201 tile whose height is `f(row, col)`.
    fn tile_bytes(f: impl Fn(usize, usize) -> i16) -> Vec<u8> {
        let mut out = Vec::with_capacity(1201 * 1201 * 2);
        for r in 0..1201 {
            for c in 0..1201 {
                out.extend_from_slice(&f(r, c).to_be_bytes());
            }
        }
        out
    }

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("skywin-hgt-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn tile_names_give_the_south_west_corner() {
        assert_eq!(tile_corner("N08E038.hgt"), Some((8, 38)));
        assert_eq!(tile_corner("S01W078.hgt"), Some((-1, -78)));
        assert_eq!(tile_corner("n00e000.HGT"), Some((0, 0)));
        assert_eq!(tile_corner("N08E038.tif"), None);
        assert_eq!(tile_corner("X08E038.hgt"), None);
        assert_eq!(tile_corner("N8E38.hgt"), None);
        assert_eq!(tile_corner("N91E038.hgt"), None);
    }

    #[test]
    fn heights_are_read_and_interpolated() {
        let d = dir("read");
        // Height = 2000 + row (rises to the south) + 2 × col (rises to the east).
        std::fs::write(d.join("N08E038.hgt"), tile_bytes(|r, c| 2000 + r as i16 + 2 * c as i16)).unwrap();
        std::fs::write(d.join("readme.txt"), b"not a tile").unwrap();
        let t = HgtTerrain::load(&d, 8.0).unwrap();
        assert_eq!(t.corners(), vec![(8, 38)]);
        assert_eq!(t.sigma_m(), 8.0);
        // Corners: north-west is row 0, col 0; south-east is row 1200, col 1200.
        // The north and east edges are shared with the next tiles, which are not installed.
        assert_eq!(t.elevation_m(9.0, 38.0), Some(2000.0));
        assert_eq!(t.elevation_m(9.0, 38.5).map(f64::round), Some(2000.0 + 1200.0));
        assert_eq!(t.elevation_m(8.0, 39.0), Some(2000.0 + 1200.0 + 2400.0));
        assert_eq!(t.elevation_m(8.0, 39.0 - 1e-12).map(f64::round), Some(2000.0 + 1200.0 + 2400.0));
        // Half-way between samples in both directions.
        let step = 1.0 / 1200.0;
        let h = t.elevation_m(9.0 - 10.5 * step, 38.0 + 20.5 * step).unwrap();
        assert!((h - (2000.0 + 10.5 + 41.0)).abs() < 1e-6, "{h}");
        // Outside the installed tile: unknown, not zero.
        assert_eq!(t.elevation_m(7.5, 38.5), None);
        assert_eq!(t.elevation_m(8.5, 39.5), None);
        assert_eq!(t.elevation_m(f64::NAN, 38.5), None);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn southern_and_western_tiles_are_found() {
        let d = dir("sw");
        std::fs::write(d.join("S02W079.hgt"), tile_bytes(|_, _| 3100)).unwrap();
        let t = HgtTerrain::load(&d, 8.0).unwrap();
        // -1.5°, -78.5° lies in the cell with its south-west corner at -2°, -79°.
        assert_eq!(t.elevation_m(-1.5, -78.5), Some(3100.0));
        assert_eq!(t.elevation_m(-0.5, -78.5), None);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn voids_are_unknown() {
        let d = dir("void");
        std::fs::write(d.join("N08E038.hgt"), tile_bytes(|r, c| if r == 600 && c == 600 { VOID } else { 1500 })).unwrap();
        let t = HgtTerrain::load(&d, 8.0).unwrap();
        let step = 1.0 / 1200.0;
        // Any cell touching the void sample has no height...
        assert_eq!(t.elevation_m(9.0 - 600.0 * step, 38.0 + 600.0 * step), None);
        assert_eq!(t.elevation_m(9.0 - 599.5 * step, 38.0 + 599.5 * step), None);
        // ...the cells around it do.
        assert_eq!(t.elevation_m(9.0 - 598.5 * step, 38.0 + 598.5 * step), Some(1500.0));
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn bad_folders_and_tiles_are_refused() {
        let d = dir("bad");
        assert!(HgtTerrain::load(&d, 8.0).unwrap_err().contains("no .hgt tiles"));
        std::fs::write(d.join("N08E038.hgt"), [0u8; 100]).unwrap();
        assert!(HgtTerrain::load(&d, 8.0).unwrap_err().contains("neither"));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("tile.hgt"), tile_bytes(|_, _| 0)).unwrap();
        assert!(HgtTerrain::load(&d, 8.0).unwrap_err().contains("not a tile name"));
        std::fs::remove_dir_all(&d).ok();
        assert!(HgtTerrain::load(&d, 8.0).is_err());
    }
}
