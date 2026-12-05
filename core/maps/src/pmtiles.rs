//! PMTiles version 3: one file holding a tile pyramid, read by tile id with a directory lookup
//! (ADR 0004). Only what the station needs: raster tiles, no internal compression, written
//! clustered (tile data in tile-id order), identical tiles stored once.
//!
//! Layout: a 127-byte header, the root directory, metadata (JSON), leaf directories, then the
//! tile data. A directory is a list of entries (tile id, run length, offset, length), varint
//! encoded column by column; an entry with run length 0 points at a leaf directory instead of
//! a tile. Tile ids number the tiles of zoom 0, then zoom 1, ... each zoom along a Hilbert
//! curve, so neighbouring tiles sit close in the file.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

pub const HEADER_LEN: usize = 127;
/// The header and the root directory must fit in the first 16 KiB.
pub const ROOT_MAX: usize = 16384 - HEADER_LEN;
const MAGIC: &[u8; 7] = b"PMTiles";
const COMPRESSION_NONE: u8 = 1;
/// Highest zoom accepted (tile ids stay well inside u64).
pub const MAX_ZOOM: u8 = 26;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileType {
    Png,
    Jpeg,
    Webp,
}

impl TileType {
    fn code(self) -> u8 {
        match self {
            TileType::Png => 2,
            TileType::Jpeg => 3,
            TileType::Webp => 4,
        }
    }
    fn from_code(c: u8) -> Option<Self> {
        Some(match c {
            2 => TileType::Png,
            3 => TileType::Jpeg,
            4 => TileType::Webp,
            _ => return None,
        })
    }
    pub fn from_extension(ext: &str) -> Option<Self> {
        Some(match ext.to_ascii_lowercase().as_str() {
            "png" => TileType::Png,
            "jpg" | "jpeg" => TileType::Jpeg,
            "webp" => TileType::Webp,
            _ => return None,
        })
    }
    pub fn name(self) -> &'static str {
        match self {
            TileType::Png => "png",
            TileType::Jpeg => "jpeg",
            TileType::Webp => "webp",
        }
    }
    pub fn mime(self) -> &'static str {
        match self {
            TileType::Png => "image/png",
            TileType::Jpeg => "image/jpeg",
            TileType::Webp => "image/webp",
        }
    }
}

/// Tiles before zoom `z`: 1 + 4 + ... + 4^(z-1).
fn tiles_before(z: u8) -> u64 {
    ((1u64 << (2 * z as u32)) - 1) / 3
}

/// The tile id of z/x/y (XYZ scheme, y down from the north).
pub fn tile_id(z: u8, x: u32, y: u32) -> Option<u64> {
    if z > MAX_ZOOM {
        return None;
    }
    let n = 1u64 << z;
    let (mut x, mut y) = (x as u64, y as u64);
    if x >= n || y >= n {
        return None;
    }
    let mut d = 0u64;
    let mut s = n / 2;
    while s > 0 {
        let rx = u64::from(x & s > 0);
        let ry = u64::from(y & s > 0);
        d += s * s * ((3 * rx) ^ ry);
        // Rotate the quadrant. Only the bits below `s` matter from here on.
        if ry == 0 {
            if rx == 1 {
                x = s - 1 - (x & (s - 1));
                y = s - 1 - (y & (s - 1));
            }
            std::mem::swap(&mut x, &mut y);
        }
        s /= 2;
    }
    Some(tiles_before(z) + d)
}

/// z/x/y of a tile id.
pub fn tile_zxy(id: u64) -> Option<(u8, u32, u32)> {
    let mut z = 0u8;
    while z <= MAX_ZOOM {
        if id < tiles_before(z + 1) {
            break;
        }
        z += 1;
    }
    if z > MAX_ZOOM {
        return None;
    }
    let n = 1u64 << z;
    let mut t = id - tiles_before(z);
    let (mut x, mut y) = (0u64, 0u64);
    let mut s = 1u64;
    while s < n {
        let rx = 1 & (t / 2);
        let ry = 1 & (t ^ rx);
        if ry == 0 {
            if rx == 1 {
                x = s - 1 - x;
                y = s - 1 - y;
            }
            std::mem::swap(&mut x, &mut y);
        }
        x += s * rx;
        y += s * ry;
        t /= 4;
        s *= 2;
    }
    Some((z, x as u32, y as u32))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    tile_id: u64,
    offset: u64,
    length: u32,
    /// Consecutive tile ids with this content; 0 means the entry points at a leaf directory.
    run_length: u32,
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn get_varint(b: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *b.get(*pos).ok_or("directory ends early")?;
        *pos += 1;
        v |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(v);
        }
    }
    Err("varint too long".into())
}

fn encode_dir(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::new();
    put_varint(&mut out, entries.len() as u64);
    let mut last = 0;
    for e in entries {
        put_varint(&mut out, e.tile_id - last);
        last = e.tile_id;
    }
    for e in entries {
        put_varint(&mut out, e.run_length.into());
    }
    for e in entries {
        put_varint(&mut out, e.length.into());
    }
    for (i, e) in entries.iter().enumerate() {
        // 0 means "right after the previous entry's data".
        if i > 0 && e.offset == entries[i - 1].offset + u64::from(entries[i - 1].length) {
            put_varint(&mut out, 0);
        } else {
            put_varint(&mut out, e.offset + 1);
        }
    }
    out
}

fn decode_dir(b: &[u8]) -> Result<Vec<Entry>, String> {
    let mut pos = 0;
    let n = get_varint(b, &mut pos)? as usize;
    if n > b.len() {
        return Err("directory entry count is impossible".into());
    }
    let mut entries = vec![Entry { tile_id: 0, offset: 0, length: 0, run_length: 0 }; n];
    let mut last = 0u64;
    for e in entries.iter_mut() {
        last = last.checked_add(get_varint(b, &mut pos)?).ok_or("tile id overflow")?;
        e.tile_id = last;
    }
    for e in entries.iter_mut() {
        e.run_length = u32::try_from(get_varint(b, &mut pos)?).map_err(|_| "run length too large")?;
    }
    for e in entries.iter_mut() {
        e.length = u32::try_from(get_varint(b, &mut pos)?).map_err(|_| "length too large")?;
    }
    for i in 0..n {
        let v = get_varint(b, &mut pos)?;
        entries[i].offset = if v == 0 && i > 0 {
            entries[i - 1].offset.checked_add(u64::from(entries[i - 1].length)).ok_or("offset overflow")?
        } else if v == 0 {
            return Err("first entry has no offset".into());
        } else {
            v - 1
        };
    }
    Ok(entries)
}

/// What the header says about the archive.
#[derive(Debug, Clone, PartialEq)]
pub struct Header {
    pub tile_type: TileType,
    pub min_zoom: u8,
    pub max_zoom: u8,
    /// West, south, east, north in degrees.
    pub bounds: [f64; 4],
    pub center_zoom: u8,
    /// Longitude, latitude.
    pub center: [f64; 2],
    pub addressed_tiles: u64,
    pub tile_entries: u64,
    pub tile_contents: u64,
    root: (u64, u64),
    metadata: (u64, u64),
    leaves: (u64, u64),
    data: (u64, u64),
}

fn e7(v: f64) -> i32 {
    (v * 1e7).round() as i32
}

fn header_bytes(h: &Header) -> Vec<u8> {
    let mut b = Vec::with_capacity(HEADER_LEN);
    b.extend_from_slice(MAGIC);
    b.push(3);
    for v in [h.root.0, h.root.1, h.metadata.0, h.metadata.1, h.leaves.0, h.leaves.1, h.data.0, h.data.1, h.addressed_tiles, h.tile_entries, h.tile_contents] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.push(1); // clustered
    b.push(COMPRESSION_NONE); // internal compression
    b.push(COMPRESSION_NONE); // tile compression (images are compressed already)
    b.push(h.tile_type.code());
    b.push(h.min_zoom);
    b.push(h.max_zoom);
    for v in [h.bounds[0], h.bounds[1], h.bounds[2], h.bounds[3]] {
        b.extend_from_slice(&e7(v).to_le_bytes());
    }
    b.push(h.center_zoom);
    b.extend_from_slice(&e7(h.center[0]).to_le_bytes());
    b.extend_from_slice(&e7(h.center[1]).to_le_bytes());
    debug_assert_eq!(b.len(), HEADER_LEN);
    b
}

fn parse_header(b: &[u8]) -> Result<Header, String> {
    if b.len() < HEADER_LEN || &b[..7] != MAGIC {
        return Err("not a PMTiles file".into());
    }
    if b[7] != 3 {
        return Err(format!("PMTiles version {} is not supported (3 is)", b[7]));
    }
    let u = |i: usize| u64::from_le_bytes(b[8 + 8 * i..16 + 8 * i].try_into().expect("8 bytes"));
    let deg = |at: usize| f64::from(i32::from_le_bytes(b[at..at + 4].try_into().expect("4 bytes"))) / 1e7;
    if b[97] != COMPRESSION_NONE {
        return Err("compressed directories are not supported; rebuild with skywin-maps".into());
    }
    if b[98] != COMPRESSION_NONE {
        return Err("compressed tiles are not supported; rebuild with skywin-maps".into());
    }
    let tile_type = TileType::from_code(b[99]).ok_or_else(|| format!("tile type {} is not a raster image", b[99]))?;
    if b[100] > b[101] || b[101] > MAX_ZOOM {
        return Err(format!("zooms {} to {} are not valid (at most {MAX_ZOOM})", b[100], b[101]));
    }
    Ok(Header {
        root: (u(0), u(1)),
        metadata: (u(2), u(3)),
        leaves: (u(4), u(5)),
        data: (u(6), u(7)),
        addressed_tiles: u(8),
        tile_entries: u(9),
        tile_contents: u(10),
        tile_type,
        min_zoom: b[100],
        max_zoom: b[101],
        bounds: [deg(102), deg(106), deg(110), deg(114)],
        center_zoom: b[118],
        center: [deg(119), deg(123)],
    })
}

/// Lon/lat bounds of an XYZ tile: west, south, east, north.
pub fn tile_bounds(z: u8, x: u32, y: u32) -> [f64; 4] {
    let n = f64::from(1u32 << z);
    let lon = |x: f64| x / n * 360.0 - 180.0;
    let lat = |y: f64| (std::f64::consts::PI * (1.0 - 2.0 * y / n)).sinh().atan().to_degrees();
    [lon(f64::from(x)), lat(f64::from(y) + 1.0), lon(f64::from(x) + 1.0), lat(f64::from(y))]
}

/// The XYZ tile holding a point at zoom `z`, or None outside Web Mercator's range.
pub fn tile_at(lat: f64, lon: f64, z: u8) -> Option<(u32, u32)> {
    if !lat.is_finite() || !lon.is_finite() || lat.abs() > 85.051_128 || !(-180.0..=180.0).contains(&lon) {
        return None;
    }
    let n = f64::from(1u32 << z);
    let x = ((lon + 180.0) / 360.0 * n).floor().min(n - 1.0);
    let r = lat.to_radians();
    let y = ((1.0 - (r.tan() + 1.0 / r.cos()).ln() / std::f64::consts::PI) / 2.0 * n).floor().clamp(0.0, n - 1.0);
    Some((x as u32, y as u32))
}

/// Write an archive from tiles given as (z, x, y, bytes), with `metadata` (a JSON object).
pub fn write(path: &Path, tile_type: TileType, tiles: Vec<(u8, u32, u32, Vec<u8>)>, metadata: &serde_json::Value) -> Result<Header, String> {
    if tiles.is_empty() {
        return Err("no tiles".into());
    }
    let mut by_id = Vec::with_capacity(tiles.len());
    for (z, x, y, data) in tiles {
        let id = tile_id(z, x, y).ok_or_else(|| format!("tile {z}/{x}/{y} is outside its zoom level"))?;
        if data.is_empty() {
            return Err(format!("tile {z}/{x}/{y} is empty"));
        }
        by_id.push((id, z, x, y, data));
    }
    by_id.sort_by_key(|t| t.0);
    if let Some(w) = by_id.windows(2).find(|w| w[0].0 == w[1].0) {
        return Err(format!("tile {}/{}/{} is given twice", w[0].1, w[0].2, w[0].3));
    }

    // Tile data, each distinct content once; consecutive ids with the same content share a run.
    let mut data = Vec::new();
    let mut seen: HashMap<Vec<u8>, (u64, u32)> = HashMap::new();
    let mut entries: Vec<Entry> = Vec::new();
    let (mut west, mut south, mut east, mut north) = (180.0f64, 90.0f64, -180.0f64, -90.0f64);
    let (mut zmin, mut zmax) = (u8::MAX, 0u8);
    for (id, z, x, y, bytes) in by_id.iter() {
        let b = tile_bounds(*z, *x, *y);
        west = west.min(b[0]);
        south = south.min(b[1]);
        east = east.max(b[2]);
        north = north.max(b[3]);
        zmin = zmin.min(*z);
        zmax = zmax.max(*z);
        let len = u32::try_from(bytes.len()).map_err(|_| format!("tile {z}/{x}/{y} is too large"))?;
        let (offset, length) = match seen.get(bytes) {
            Some(&at) => at,
            None => {
                let at = (data.len() as u64, len);
                data.extend_from_slice(bytes);
                seen.insert(bytes.clone(), at);
                at
            }
        };
        match entries.last_mut() {
            Some(last) if last.offset == offset && last.tile_id + u64::from(last.run_length) == *id => last.run_length += 1,
            _ => entries.push(Entry { tile_id: *id, offset, length, run_length: 1 }),
        }
    }

    // The root directory, or leaves with a root pointing at them when it does not fit.
    let mut root = encode_dir(&entries);
    let mut leaves = Vec::new();
    let mut leaf_size = 4096;
    while root.len() > ROOT_MAX {
        leaves.clear();
        let mut pointers = Vec::new();
        for chunk in entries.chunks(leaf_size) {
            let enc = encode_dir(chunk);
            pointers.push(Entry { tile_id: chunk[0].tile_id, offset: leaves.len() as u64, length: enc.len() as u32, run_length: 0 });
            leaves.extend_from_slice(&enc);
        }
        root = encode_dir(&pointers);
        leaf_size *= 2;
    }

    let meta = serde_json::to_vec(metadata).map_err(|e| e.to_string())?;
    let root_at = HEADER_LEN as u64;
    let meta_at = root_at + root.len() as u64;
    let leaves_at = meta_at + meta.len() as u64;
    let data_at = leaves_at + leaves.len() as u64;
    // As stored: whole 1e-7 degrees.
    let q = |v: f64| f64::from(e7(v)) / 1e7;
    let center = [q((west + east) / 2.0), q((south + north) / 2.0)];
    let h = Header {
        tile_type,
        min_zoom: zmin,
        max_zoom: zmax,
        bounds: [q(west), q(south), q(east), q(north)],
        center_zoom: zmin.max(zmax.saturating_sub(2)),
        center,
        addressed_tiles: by_id.len() as u64,
        tile_entries: entries.len() as u64,
        tile_contents: seen.len() as u64,
        root: (root_at, root.len() as u64),
        metadata: (meta_at, meta.len() as u64),
        leaves: (leaves_at, leaves.len() as u64),
        data: (data_at, data.len() as u64),
    };
    let mut out = header_bytes(&h);
    out.extend_from_slice(&root);
    out.extend_from_slice(&meta);
    out.extend_from_slice(&leaves);
    out.extend_from_slice(&data);
    std::fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(h)
}

/// An archive open for reading. The root directory is held in memory; leaves and tiles are
/// read from the file when asked for.
pub struct Reader {
    file: std::fs::File,
    pub header: Header,
    root: Vec<Entry>,
    pub metadata: serde_json::Value,
}

impl std::fmt::Debug for Reader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reader").field("header", &self.header).finish()
    }
}

impl Reader {
    pub fn open(path: &Path) -> Result<Self, String> {
        let err = |e: std::io::Error| format!("{}: {e}", path.display());
        let mut file = std::fs::File::open(path).map_err(err)?;
        let len = file.metadata().map_err(err)?.len();
        let mut head = vec![0u8; HEADER_LEN];
        file.read_exact(&mut head).map_err(|_| format!("{}: not a PMTiles file", path.display()))?;
        let header = parse_header(&head).map_err(|e| format!("{}: {e}", path.display()))?;
        for (what, (at, n)) in [("root directory", header.root), ("metadata", header.metadata), ("leaf directories", header.leaves), ("tile data", header.data)] {
            if at.checked_add(n).is_none_or(|end| end > len) {
                return Err(format!("{}: {what} lies outside the file", path.display()));
            }
        }
        let read = |file: &mut std::fs::File, (at, n): (u64, u64)| -> Result<Vec<u8>, String> {
            let mut b = vec![0u8; n as usize];
            file.seek(SeekFrom::Start(at)).map_err(err)?;
            file.read_exact(&mut b).map_err(err)?;
            Ok(b)
        };
        let root = decode_dir(&read(&mut file, header.root)?).map_err(|e| format!("{}: root directory: {e}", path.display()))?;
        let meta = read(&mut file, header.metadata)?;
        let metadata = if meta.is_empty() { serde_json::Value::Null } else { serde_json::from_slice(&meta).map_err(|e| format!("{}: metadata: {e}", path.display()))? };
        Ok(Self { file, header, root, metadata })
    }

    /// `n` bytes at `at`, which must lie inside `section` (offset, length) of the file.
    /// Positional reads, so tile reads for one area run in parallel.
    fn read_at(&self, section: (u64, u64), at: u64, n: u64) -> Result<Vec<u8>, String> {
        let end = at.checked_add(n).ok_or("entry outside the archive")?;
        if at < section.0 || end > section.0 + section.1 {
            return Err("entry outside its section of the archive".into());
        }
        let mut b = vec![0u8; n as usize];
        let mut done = 0;
        while done < b.len() {
            #[cfg(windows)]
            let got = std::os::windows::fs::FileExt::seek_read(&self.file, &mut b[done..], at + done as u64);
            #[cfg(unix)]
            let got = std::os::unix::fs::FileExt::read_at(&self.file, &mut b[done..], at + done as u64);
            match got.map_err(|e| e.to_string())? {
                0 => return Err("archive ends early".into()),
                k => done += k,
            }
        }
        Ok(b)
    }

    /// Where a tile's bytes are, if the archive has it.
    fn locate(&self, id: u64) -> Result<Option<(u64, u32)>, String> {
        let mut dir = std::borrow::Cow::Borrowed(&self.root);
        // Root, then at most a few levels of leaves.
        for _ in 0..4 {
            let i = match dir.binary_search_by_key(&id, |e| e.tile_id) {
                Ok(i) => i,
                Err(0) => return Ok(None),
                Err(i) => i - 1,
            };
            let e = dir[i];
            if e.run_length == 0 {
                let at = self.header.leaves.0.checked_add(e.offset).ok_or("leaf outside the archive")?;
                let leaf = self.read_at(self.header.leaves, at, e.length.into())?;
                dir = std::borrow::Cow::Owned(decode_dir(&leaf)?);
                continue;
            }
            if id >= e.tile_id.saturating_add(u64::from(e.run_length)) {
                return Ok(None);
            }
            return Ok(Some((self.header.data.0.checked_add(e.offset).ok_or("tile outside the archive")?, e.length)));
        }
        Err("leaf directories nested too deep".into())
    }

    /// The tile's bytes, or None where the archive has no tile.
    pub fn tile(&self, z: u8, x: u32, y: u32) -> Result<Option<Vec<u8>>, String> {
        if z < self.header.min_zoom || z > self.header.max_zoom {
            return Ok(None);
        }
        let Some(id) = tile_id(z, x, y) else { return Ok(None) };
        match self.locate(id)? {
            Some((at, n)) => self.read_at(self.header.data, at, n.into()).map(Some),
            None => Ok(None),
        }
    }

    /// Whether the archive has the tile (no tile data is read).
    pub fn has(&self, z: u8, x: u32, y: u32) -> Result<bool, String> {
        match tile_id(z, x, y) {
            Some(id) if (self.header.min_zoom..=self.header.max_zoom).contains(&z) => Ok(self.locate(id)?.is_some()),
            _ => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("skywin-pmtiles-{name}-{}-{:?}", std::process::id(), std::thread::current().id()))
    }

    #[test]
    fn tile_ids_follow_the_pmtiles_hilbert_order() {
        // Values from the PMTiles specification's reference implementation.
        assert_eq!(tile_id(0, 0, 0), Some(0));
        assert_eq!(tile_id(1, 0, 0), Some(1));
        assert_eq!(tile_id(1, 0, 1), Some(2));
        assert_eq!(tile_id(1, 1, 1), Some(3));
        assert_eq!(tile_id(1, 1, 0), Some(4));
        assert_eq!(tile_id(2, 0, 0), Some(5));
        assert_eq!(tile_id(12, 3423, 1763), Some(19078479));
        assert_eq!(tile_id(1, 2, 0), None);
        for z in 0..=8u8 {
            let n = 1u32 << z;
            for (x, y) in [(0, 0), (n - 1, 0), (0, n - 1), (n - 1, n - 1), (n / 3, n / 2)] {
                assert_eq!(tile_zxy(tile_id(z, x, y).unwrap()), Some((z, x, y)));
            }
        }
    }

    #[test]
    fn tiles_and_points_agree() {
        // Addis Ababa at zoom 12.
        let (x, y) = tile_at(9.0, 38.75, 12).unwrap();
        let b = tile_bounds(12, x, y);
        assert!(b[0] <= 38.75 && 38.75 < b[2] && b[1] <= 9.0 && 9.0 < b[3], "{b:?}");
        assert_eq!(tile_at(89.0, 0.0, 3), None);
    }

    #[test]
    fn written_archives_read_back_with_shared_and_missing_tiles() {
        let p = tmp("small");
        let blank = vec![7u8; 40];
        let mut tiles = vec![(0, 0, 0, vec![1, 2, 3])];
        for x in 0..2 {
            for y in 0..2 {
                tiles.push((1, x, y, if x == 1 && y == 1 { vec![9u8; 5] } else { blank.clone() }));
            }
        }
        let h = write(&p, TileType::Png, tiles, &serde_json::json!({"name": "t"})).unwrap();
        assert_eq!((h.addressed_tiles, h.tile_contents), (5, 3));
        let r = Reader::open(&p).unwrap();
        assert_eq!(r.header, h);
        assert_eq!(r.metadata["name"], "t");
        assert_eq!(r.tile(0, 0, 0).unwrap(), Some(vec![1, 2, 3]));
        assert_eq!(r.tile(1, 0, 1).unwrap(), Some(blank.clone()));
        assert_eq!(r.tile(1, 1, 1).unwrap(), Some(vec![9u8; 5]));
        assert_eq!(r.tile(2, 0, 0).unwrap(), None);
        assert!(r.has(1, 1, 0).unwrap());
        // The whole world at zoom 0 and 1.
        assert_eq!(h.bounds[0], -180.0);
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn large_archives_use_leaf_directories() {
        let p = tmp("large");
        // 128 x 128 tiles at zoom 10, each different: far more than the root can hold.
        let mut tiles = Vec::new();
        for x in 0..128u32 {
            for y in 0..128u32 {
                tiles.push((10, 500 + x, 400 + y, (x * 1000 + y).to_le_bytes().to_vec()));
            }
        }
        let h = write(&p, TileType::Jpeg, tiles, &serde_json::json!({})).unwrap();
        assert!(h.leaves.1 > 0, "expected leaf directories");
        let r = Reader::open(&p).unwrap();
        for (x, y) in [(0u32, 0u32), (127, 127), (64, 3), (5, 99)] {
            assert_eq!(r.tile(10, 500 + x, 400 + y).unwrap(), Some((x * 1000 + y).to_le_bytes().to_vec()));
        }
        assert_eq!(r.tile(10, 499, 400).unwrap(), None);
        assert_eq!(r.tile(10, 628, 400).unwrap(), None);
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn damaged_files_are_refused() {
        let p = tmp("bad");
        std::fs::write(&p, b"not a map").unwrap();
        assert!(Reader::open(&p).unwrap_err().contains("not a PMTiles"));
        write(&p, TileType::Png, vec![(0, 0, 0, vec![1])], &serde_json::json!({})).unwrap();
        let mut b = std::fs::read(&p).unwrap();
        b.truncate(b.len() - 1);
        std::fs::write(&p, &b).unwrap();
        assert!(Reader::open(&p).unwrap_err().contains("outside the file"));
        std::fs::remove_file(&p).ok();
    }
}
