//! Synthetic map data for tests, the simulation demo and training: PNG tiles of a made-up
//! landscape (fields in a 250 m checker, a road grid every kilometre, a river) and `.hgt`
//! elevation. It is drawn from world coordinates, so tiles line up across zoom levels. Never
//! for flying: real packages are built from real imagery and elevation.

use crate::pmtiles::{tile_at, tile_bounds};
use std::path::Path;

const PALETTE: [[u8; 3]; 4] = [
    [0xe9, 0xe4, 0xd4], // field, light
    [0xd6, 0xdc, 0xc0], // field, green
    [0x9a, 0x8f, 0x86], // road
    [0x8e, 0xb8, 0xd8], // water
];

fn crc32(data: &[&[u8]]) -> u32 {
    let mut table = [0u32; 256];
    for (i, t) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *t = c;
    }
    let mut c = 0xffff_ffffu32;
    for part in data {
        for &b in *part {
            c = table[((c ^ u32::from(b)) & 0xff) as usize] ^ (c >> 8);
        }
    }
    c ^ 0xffff_ffff
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&[kind, data]).to_be_bytes());
}

/// A 256 × 256 PNG with 2-bit palette indexes (row-major, values 0 to 3).
pub fn png(pixels: &[u8]) -> Vec<u8> {
    assert_eq!(pixels.len(), 256 * 256);
    // Raw scanlines: filter byte 0, then four pixels per byte, high bits first.
    let mut raw = Vec::with_capacity(256 * 65);
    for row in pixels.chunks(256) {
        raw.push(0);
        for q in row.chunks(4) {
            raw.push(q[0] << 6 | q[1] << 4 | q[2] << 2 | q[3]);
        }
    }
    // zlib with stored (uncompressed) deflate blocks.
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, b) in blocks.iter().enumerate() {
        z.push(u8::from(i + 1 == blocks.len()));
        let len = b.len() as u16;
        z.extend_from_slice(&len.to_le_bytes());
        z.extend_from_slice(&(!len).to_le_bytes());
        z.extend_from_slice(b);
    }
    let (mut a, mut s) = (1u32, 0u32);
    for &b in &raw {
        a = (a + u32::from(b)) % 65521;
        s = (s + a) % 65521;
    }
    z.extend_from_slice(&(s << 16 | a).to_be_bytes());

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&256u32.to_be_bytes());
    ihdr.extend_from_slice(&256u32.to_be_bytes());
    ihdr.extend_from_slice(&[2, 3, 0, 0, 0]); // 2-bit, palette, deflate, no filter, no interlace
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"PLTE", &PALETTE.concat());
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// The made-up landscape's colour at a point.
fn landscape(lat: f64, lon: f64, metres_per_px: f64) -> u8 {
    let my = lat * 110_574.0;
    let mx = lon * 111_320.0 * lat.to_radians().cos();
    // A river meandering west to east.
    let river = 8.9765 + 0.0025 * ((lon - 38.75) * 420.0).sin();
    if ((lat - river) * 110_574.0).abs() < (25.0f64).max(metres_per_px) {
        return 3;
    }
    // Roads every kilometre, at least a pixel wide.
    let half = (6.0f64).max(metres_per_px * 0.6);
    if mx.rem_euclid(1000.0) < half * 2.0 || my.rem_euclid(1000.0) < half * 2.0 {
        return 2;
    }
    ((mx / 250.0).floor() as i64 + (my / 250.0).floor() as i64).rem_euclid(2) as u8
}

/// Draw one tile.
pub fn tile(z: u8, x: u32, y: u32) -> Vec<u8> {
    let b = tile_bounds(z, x, y);
    let n = f64::from(1u32 << z) * 256.0;
    let mut px = vec![0u8; 256 * 256];
    let mid_lat = (b[1] + b[3]) / 2.0;
    let metres_per_px = 156_543.03 * mid_lat.to_radians().cos() / f64::from(1u32 << z);
    for j in 0..256u32 {
        let gy = f64::from(y) * 256.0 + f64::from(j) + 0.5;
        let lat = (std::f64::consts::PI * (1.0 - 2.0 * gy / n)).sinh().atan().to_degrees();
        for i in 0..256u32 {
            let gx = f64::from(x) * 256.0 + f64::from(i) + 0.5;
            let lon = gx / n * 360.0 - 180.0;
            px[(j * 256 + i) as usize] = landscape(lat, lon, metres_per_px);
        }
    }
    png(&px)
}

/// Write `<dir>/<z>/<x>/<y>.png` tiles covering `radius_m` around a point. Returns the count.
pub fn write_tiles(dir: &Path, lat: f64, lon: f64, radius_m: f64, zooms: std::ops::RangeInclusive<u8>) -> Result<usize, String> {
    let dlat = radius_m / 110_574.0;
    let dlon = radius_m / (111_320.0 * lat.to_radians().cos());
    let mut n = 0;
    for z in zooms {
        let (x0, y0) = tile_at(lat + dlat, lon - dlon, z).ok_or("outside Web Mercator")?;
        let (x1, y1) = tile_at(lat - dlat, lon + dlon, z).ok_or("outside Web Mercator")?;
        for x in x0..=x1 {
            let d = dir.join(z.to_string()).join(x.to_string());
            std::fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
            for y in y0..=y1 {
                std::fs::write(d.join(format!("{y}.png")), tile(z, x, y)).map_err(|e| e.to_string())?;
                n += 1;
            }
        }
    }
    Ok(n)
}

/// Write a 3 arc-second (1201 × 1201) `.hgt` tile whose south-west corner is `lat`, `lon`,
/// with heights from `height(lat, lon)` in metres above sea level.
pub fn write_hgt(dir: &Path, lat: i32, lon: i32, height: impl Fn(f64, f64) -> i16) -> Result<std::path::PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let name = format!("{}{:02}{}{:03}.hgt", if lat >= 0 { 'N' } else { 'S' }, lat.abs(), if lon >= 0 { 'E' } else { 'W' }, lon.abs());
    let mut b = Vec::with_capacity(1201 * 1201 * 2);
    // Rows run north to south, columns west to east.
    for r in 0..1201 {
        let la = f64::from(lat) + 1.0 - f64::from(r) / 1200.0;
        for c in 0..1201 {
            let lo = f64::from(lon) + f64::from(c) / 1200.0;
            b.extend_from_slice(&height(la, lo).to_be_bytes());
        }
    }
    let p = dir.join(name);
    std::fs::write(&p, b).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(p)
}

/// The demo's hill: level ground at 2355 m (the simulator's home height) with a 120 m rise about 1.2 km north-east of the
/// simulator's home (8.9806, 38.7578), so a low route over it fails terrain clearance.
pub fn demo_height(lat: f64, lon: f64) -> i16 {
    let (dy, dx) = ((lat - 8.9900) * 110_574.0, (lon - 38.7660) * 109_960.0);
    let r2 = (dx * dx + dy * dy) / (400.0 * 400.0);
    (2355.0 + 120.0 * (-r2).exp()).round() as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_is_well_formed() {
        let p = tile(16, 39_825, 31_134);
        assert!(p.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(&p[12..16], b"IHDR");
        assert!(p.ends_with(&[0xae, 0x42, 0x60, 0x82]), "IEND CRC");
        // Known CRC-32 of "123456789".
        assert_eq!(crc32(&[b"123456789"]), 0xcbf4_3926);
    }

    #[test]
    fn the_demo_hill_rises_north_east_of_home() {
        assert_eq!(demo_height(8.9806, 38.7578), 2355);
        assert!(demo_height(8.9900, 38.7660) >= 2474);
    }
}
