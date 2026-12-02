//! MISB ST 0601 UAS Datalink Local Set (VI-01): the metadata many payloads send next to the
//! video, one packet per frame or a few per second.
//!
//! A packet is the 16-byte Universal Label key, a BER length, then local-set items (BER-OID
//! tag, BER length, value). The last item is the checksum (tag 1). Values are integers mapped
//! onto physical ranges ("IMAPA"); for signed values the most negative integer means "out of
//! range" and decodes as `None`.
//!
//! [`decode`] reads the tags Skywin uses for the footprint, geolocation and the video readout;
//! other tags are counted in `unknown_tags` and ignored. [`encode`] writes the same tags, for
//! the simulator and tests.

use serde::Serialize;

/// Universal Label key of the UAS Datalink Local Set.
pub const UAS_LS_KEY: [u8; 16] = [0x06, 0x0E, 0x2B, 0x34, 0x02, 0x0B, 0x01, 0x01, 0x0E, 0x01, 0x03, 0x01, 0x01, 0x00, 0x00, 0x00];

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum KlvError {
    #[error("not a UAS Datalink Local Set (wrong key)")]
    WrongKey,
    #[error("packet ends early")]
    Truncated,
    #[error("no checksum item at the end of the packet")]
    NoChecksum,
    #[error("checksum mismatch: packet says {found:#06x}, bytes give {computed:#06x}")]
    Checksum { found: u16, computed: u16 },
}

/// One decoded packet. Every value is optional: payloads send different subsets, and a value
/// the payload marks out of range is `None`, not 0.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Klv {
    /// Tag 2: microseconds since 1970-01-01 (MISP time).
    pub timestamp_us: Option<u64>,
    /// Tag 3.
    pub mission_id: Option<String>,
    /// Tag 10.
    pub platform_designation: Option<String>,
    /// Tag 11.
    pub image_source_sensor: Option<String>,
    /// Tag 5: degrees clockwise from true north, 0..360.
    pub platform_heading_deg: Option<f64>,
    /// Tag 6 (±20°) or tag 90 (full range, ±90°), positive nose up.
    pub platform_pitch_deg: Option<f64>,
    /// Tag 7 (±50°) or tag 91 (full range, ±90°), positive right wing down.
    pub platform_roll_deg: Option<f64>,
    /// Tags 13, 14: WGS84 degrees.
    pub sensor_lat: Option<f64>,
    pub sensor_lon: Option<f64>,
    /// Tag 15: metres above mean sea level.
    pub sensor_alt_m: Option<f64>,
    /// Tags 16, 17: degrees.
    pub hfov_deg: Option<f64>,
    pub vfov_deg: Option<f64>,
    /// Tag 18: degrees clockwise from the aircraft nose, 0..360.
    pub sensor_rel_azimuth_deg: Option<f64>,
    /// Tag 19: degrees, negative below the aircraft's horizontal plane.
    pub sensor_rel_elevation_deg: Option<f64>,
    /// Tag 20: degrees, 0..360.
    pub sensor_rel_roll_deg: Option<f64>,
    /// Tag 21: metres from the sensor to the frame centre.
    pub slant_range_m: Option<f64>,
    /// Tag 22: metres.
    pub target_width_m: Option<f64>,
    /// Tags 23, 24, 25.
    pub frame_center_lat: Option<f64>,
    pub frame_center_lon: Option<f64>,
    pub frame_center_elev_m: Option<f64>,
    /// Image corners (lat, lon), points 1 to 4: tags 82-89, or tags 26-33 (offsets from the
    /// frame centre). `None` unless all four are known.
    pub corners: Option<[(f64, f64); 4]>,
    /// Tag 65.
    pub ls_version: Option<u8>,
    /// Items with tags this decoder does not read (security, VMTI and others).
    pub unknown_tags: u32,
    /// Items with a known tag but an unexpected length, skipped.
    pub malformed_tags: Vec<u8>,
}

// ---- integer mappings (MISB ST 0601 "IMAPA") ------------------------------------------------

fn unsigned(raw: u64, bits: u32, min: f64, max: f64) -> f64 {
    min + raw as f64 * (max - min) / ((1u128 << bits) - 1) as f64
}

fn signed(raw: i64, bits: u32, range: f64) -> Option<f64> {
    // The most negative value marks "out of range".
    if raw == -(1i64 << (bits - 1)) {
        return None;
    }
    Some(raw as f64 * range / ((1u128 << bits) - 2) as f64)
}

fn to_unsigned(v: f64, bits: u32, min: f64, max: f64) -> u64 {
    let full = ((1u128 << bits) - 1) as f64;
    ((v - min) * full / (max - min)).round().clamp(0.0, full) as u64
}

fn to_signed(v: Option<f64>, bits: u32, range: f64) -> i64 {
    let Some(v) = v else { return -(1i64 << (bits - 1)) };
    let half = ((1u128 << (bits - 1)) - 1) as f64;
    (v * ((1u128 << bits) - 2) as f64 / range).round().clamp(-half, half) as i64
}

fn be(v: &[u8]) -> u64 {
    v.iter().fold(0u64, |a, b| (a << 8) | *b as u64)
}

fn be_signed(v: &[u8]) -> i64 {
    let bits = 8 * v.len() as u32;
    let u = be(v);
    if bits < 64 && u & (1 << (bits - 1)) != 0 { (u as i64) - (1i64 << bits) } else { u as i64 }
}

// ---- BER ------------------------------------------------------------------------------------

fn ber_len(b: &[u8], i: &mut usize) -> Result<usize, KlvError> {
    let first = *b.get(*i).ok_or(KlvError::Truncated)?;
    *i += 1;
    if first < 0x80 {
        return Ok(first as usize);
    }
    let n = (first & 0x7f) as usize;
    if n == 0 || n > 4 {
        return Err(KlvError::Truncated);
    }
    let bytes = b.get(*i..*i + n).ok_or(KlvError::Truncated)?;
    *i += n;
    Ok(be(bytes) as usize)
}

fn ber_oid(b: &[u8], i: &mut usize) -> Result<u32, KlvError> {
    let mut tag = 0u32;
    loop {
        let x = *b.get(*i).ok_or(KlvError::Truncated)?;
        *i += 1;
        tag = (tag << 7) | (x & 0x7f) as u32;
        if x & 0x80 == 0 {
            return Ok(tag);
        }
        if tag > 1 << 21 {
            return Err(KlvError::Truncated);
        }
    }
}

fn push_ber_len(out: &mut Vec<u8>, n: usize) {
    if n < 0x80 {
        out.push(n as u8);
    } else {
        let bytes = (n as u32).to_be_bytes();
        let skip = bytes.iter().take_while(|b| **b == 0).count();
        out.push(0x80 | (4 - skip) as u8);
        out.extend_from_slice(&bytes[skip..]);
    }
}

/// The ST 0601 16-bit checksum: a running sum of the bytes, alternately as the high and low
/// byte of a 16-bit word, over everything from the key up to and including the checksum's own
/// tag and length.
pub fn checksum(bytes: &[u8]) -> u16 {
    bytes.iter().enumerate().fold(0u16, |acc, (i, b)| acc.wrapping_add((*b as u16) << (8 * ((i + 1) % 2))))
}

// ---- decode ---------------------------------------------------------------------------------

/// Decode one packet that starts at `b[0]`. Returns the packet and its length in bytes, so a
/// caller can walk a buffer holding several.
pub fn decode(b: &[u8]) -> Result<(Klv, usize), KlvError> {
    if b.len() < 16 {
        return Err(KlvError::Truncated);
    }
    if b[..16] != UAS_LS_KEY {
        return Err(KlvError::WrongKey);
    }
    let mut i = 16;
    let len = ber_len(b, &mut i)?;
    let end = i.checked_add(len).filter(|e| *e <= b.len()).ok_or(KlvError::Truncated)?;
    // The checksum is the last item: tag 1, length 2, two bytes.
    if len < 4 || b[end - 4] != 1 || b[end - 3] != 2 {
        return Err(KlvError::NoChecksum);
    }
    let found = u16::from_be_bytes([b[end - 2], b[end - 1]]);
    let computed = checksum(&b[..end - 2]);
    if found != computed {
        return Err(KlvError::Checksum { found, computed });
    }

    let mut k = Klv::default();
    let mut offset_corners = [None::<f64>; 8];
    let mut full_corners = [None::<f64>; 8];
    let mut short_pitch = None;
    let mut short_roll = None;
    let (mut full_pitch, mut full_roll) = (None, None);
    while i < end - 4 {
        let tag = ber_oid(b, &mut i)?;
        let n = ber_len(b, &mut i)?;
        let v = b.get(i..i + n).filter(|_| i + n <= end - 4).ok_or(KlvError::Truncated)?;
        i += n;
        let want = match tag {
            2 => 8,
            5 | 15 | 16 | 17 | 22 | 25 => 2,
            6 | 7 | 26..=33 => 2,
            13 | 14 | 18 | 19 | 20 | 21 | 23 | 24 | 82..=91 => 4,
            65 => 1,
            3 | 10 | 11 => n,
            _ => {
                k.unknown_tags += 1;
                continue;
            }
        };
        if n != want {
            k.malformed_tags.push(tag as u8);
            continue;
        }
        let text = || Some(String::from_utf8_lossy(v).trim_end_matches('\0').to_string());
        match tag {
            2 => k.timestamp_us = Some(be(v)),
            3 => k.mission_id = text(),
            10 => k.platform_designation = text(),
            11 => k.image_source_sensor = text(),
            5 => k.platform_heading_deg = Some(unsigned(be(v), 16, 0.0, 360.0)),
            6 => short_pitch = signed(be_signed(v), 16, 40.0),
            7 => short_roll = signed(be_signed(v), 16, 100.0),
            13 => k.sensor_lat = signed(be_signed(v), 32, 180.0),
            14 => k.sensor_lon = signed(be_signed(v), 32, 360.0),
            15 => k.sensor_alt_m = Some(unsigned(be(v), 16, -900.0, 19000.0)),
            16 => k.hfov_deg = Some(unsigned(be(v), 16, 0.0, 180.0)),
            17 => k.vfov_deg = Some(unsigned(be(v), 16, 0.0, 180.0)),
            18 => k.sensor_rel_azimuth_deg = Some(unsigned(be(v), 32, 0.0, 360.0)),
            19 => k.sensor_rel_elevation_deg = signed(be_signed(v), 32, 360.0),
            20 => k.sensor_rel_roll_deg = Some(unsigned(be(v), 32, 0.0, 360.0)),
            21 => k.slant_range_m = Some(unsigned(be(v), 32, 0.0, 5_000_000.0)),
            22 => k.target_width_m = Some(unsigned(be(v), 16, 0.0, 10_000.0)),
            23 => k.frame_center_lat = signed(be_signed(v), 32, 180.0),
            24 => k.frame_center_lon = signed(be_signed(v), 32, 360.0),
            25 => k.frame_center_elev_m = Some(unsigned(be(v), 16, -900.0, 19000.0)),
            26..=33 => offset_corners[(tag - 26) as usize] = signed(be_signed(v), 16, 0.15),
            82..=89 => {
                let lat = (tag - 82) % 2 == 0;
                full_corners[(tag - 82) as usize] = signed(be_signed(v), 32, if lat { 180.0 } else { 360.0 });
            }
            90 => full_pitch = signed(be_signed(v), 32, 180.0),
            91 => full_roll = signed(be_signed(v), 32, 180.0),
            65 => k.ls_version = Some(v[0]),
            _ => unreachable!(),
        }
    }
    // The full-range angles win when both are present (the short ones saturate).
    k.platform_pitch_deg = full_pitch.or(short_pitch);
    k.platform_roll_deg = full_roll.or(short_roll);
    k.corners = corners(&full_corners).or_else(|| {
        let (lat0, lon0) = (k.frame_center_lat?, k.frame_center_lon?);
        let o = corners(&offset_corners)?;
        Some(o.map(|(la, lo)| (lat0 + la, lon0 + lo)))
    });
    Ok((k, end))
}

fn corners(v: &[Option<f64>; 8]) -> Option<[(f64, f64); 4]> {
    let mut out = [(0.0, 0.0); 4];
    for (p, c) in out.iter_mut().enumerate() {
        *c = (v[2 * p]?, v[2 * p + 1]?);
    }
    Some(out)
}

// ---- encode ---------------------------------------------------------------------------------

/// Write a packet holding every known value of `k` (corners as full-range tags 82-89; pitch
/// and roll as the full-range tags 90 and 91). Used by the simulator and tests.
pub fn encode(k: &Klv) -> Vec<u8> {
    let mut items = Vec::new();
    let mut item = |tag: u8, v: &[u8]| {
        items.push(tag);
        push_ber_len(&mut items, v.len());
        items.extend_from_slice(v);
    };
    let u16b = |x: u64| (x as u16).to_be_bytes();
    let u32b = |x: u64| (x as u32).to_be_bytes();
    let i32b = |x: i64| (x as i32).to_be_bytes();
    if let Some(t) = k.timestamp_us {
        item(2, &t.to_be_bytes());
    }
    for (tag, s) in [(3, &k.mission_id), (10, &k.platform_designation), (11, &k.image_source_sensor)] {
        if let Some(s) = s {
            item(tag, s.as_bytes());
        }
    }
    if let Some(v) = k.platform_heading_deg {
        item(5, &u16b(to_unsigned(v, 16, 0.0, 360.0)));
    }
    if k.sensor_lat.is_some() || k.sensor_lon.is_some() {
        item(13, &i32b(to_signed(k.sensor_lat, 32, 180.0)));
        item(14, &i32b(to_signed(k.sensor_lon, 32, 360.0)));
    }
    if let Some(v) = k.sensor_alt_m {
        item(15, &u16b(to_unsigned(v, 16, -900.0, 19000.0)));
    }
    if let Some(v) = k.hfov_deg {
        item(16, &u16b(to_unsigned(v, 16, 0.0, 180.0)));
    }
    if let Some(v) = k.vfov_deg {
        item(17, &u16b(to_unsigned(v, 16, 0.0, 180.0)));
    }
    if let Some(v) = k.sensor_rel_azimuth_deg {
        item(18, &u32b(to_unsigned(v.rem_euclid(360.0), 32, 0.0, 360.0)));
    }
    if k.sensor_rel_elevation_deg.is_some() {
        item(19, &i32b(to_signed(k.sensor_rel_elevation_deg, 32, 360.0)));
    }
    if let Some(v) = k.sensor_rel_roll_deg {
        item(20, &u32b(to_unsigned(v.rem_euclid(360.0), 32, 0.0, 360.0)));
    }
    if let Some(v) = k.slant_range_m {
        item(21, &u32b(to_unsigned(v, 32, 0.0, 5_000_000.0)));
    }
    if let Some(v) = k.target_width_m {
        item(22, &u16b(to_unsigned(v, 16, 0.0, 10_000.0)));
    }
    if k.frame_center_lat.is_some() || k.frame_center_lon.is_some() {
        item(23, &i32b(to_signed(k.frame_center_lat, 32, 180.0)));
        item(24, &i32b(to_signed(k.frame_center_lon, 32, 360.0)));
    }
    if let Some(v) = k.frame_center_elev_m {
        item(25, &u16b(to_unsigned(v, 16, -900.0, 19000.0)));
    }
    if let Some(c) = k.corners {
        for (p, (lat, lon)) in c.iter().enumerate() {
            item(82 + 2 * p as u8, &i32b(to_signed(Some(*lat), 32, 180.0)));
            item(83 + 2 * p as u8, &i32b(to_signed(Some(*lon), 32, 360.0)));
        }
    }
    if k.platform_pitch_deg.is_some() {
        item(90, &i32b(to_signed(k.platform_pitch_deg, 32, 180.0)));
    }
    if k.platform_roll_deg.is_some() {
        item(91, &i32b(to_signed(k.platform_roll_deg, 32, 180.0)));
    }
    if let Some(v) = k.ls_version {
        item(65, &[v]);
    }
    let mut out = UAS_LS_KEY.to_vec();
    push_ber_len(&mut out, items.len() + 4);
    out.extend_from_slice(&items);
    out.extend_from_slice(&[1, 2]);
    let sum = checksum(&out);
    out.extend_from_slice(&sum.to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Option<f64>, b: f64, tol: f64) {
        let a = a.unwrap_or_else(|| panic!("expected {b}, got None"));
        assert!((a - b).abs() <= tol, "{a} vs {b}");
    }

    /// Build a raw packet from (tag, value bytes) items, with a correct checksum.
    fn raw(items: &[(u8, &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for (t, v) in items {
            body.push(*t);
            push_ber_len(&mut body, v.len());
            body.extend_from_slice(v);
        }
        raw_body(&body)
    }

    fn raw_body(body: &[u8]) -> Vec<u8> {
        let mut out = UAS_LS_KEY.to_vec();
        push_ber_len(&mut out, body.len() + 4);
        out.extend_from_slice(body);
        out.extend_from_slice(&[1, 2]);
        let s = checksum(&out);
        out.extend_from_slice(&s.to_be_bytes());
        out
    }

    /// Integer to value mappings. Expected values are worked by hand from ST 0601's mapping
    /// formulas (for example tag 6: -707 x 40 / 65534). Real MISB sample streams are a
    /// separate acceptance check (VI-01).
    #[test]
    fn mappings_follow_the_standard_formulas() {
        let p = raw(&[
            (2, &0x0004_59F4_A6AA_4AA8u64.to_be_bytes()),
            (5, &[0x71, 0xC2]),
            (6, &[0xFD, 0x3D]),
            (7, &[0x08, 0xB8]),
            (13, &[0x55, 0x95, 0xB6, 0x6D]),
            (14, &[0x5B, 0x53, 0x60, 0xC4]),
            (15, &[0xC2, 0x21]),
            (16, &[0xCD, 0x9C]),
            (17, &[0xD9, 0x17]),
            (18, &[0x72, 0x4A, 0x0A, 0x20]),
            (19, &[0x87, 0xF8, 0x4B, 0x86]),
            (20, &[0x7D, 0xC5, 0x5E, 0xCE]),
            (21, &[0x03, 0x83, 0x09, 0x26]),
            (23, &[0xF1, 0x01, 0xA2, 0x29]),
            (24, &[0x14, 0xBC, 0x08, 0x2B]),
            (25, &[0x34, 0xF3]),
            (65, &[0x0B]),
        ]);
        let (k, n) = decode(&p).unwrap();
        assert_eq!(n, p.len());
        assert_eq!(k.timestamp_us, Some(1_224_807_209_913_000));
        close(k.platform_heading_deg, 159.974364843, 1e-8);
        close(k.platform_pitch_deg, -0.431531724, 1e-8);
        close(k.platform_roll_deg, 3.405865658, 1e-8);
        close(k.sensor_lat, 60.176822967, 1e-8);
        close(k.sensor_lon, 128.426759042, 1e-8);
        close(k.sensor_alt_m, 14190.719463, 1e-5);
        close(k.hfov_deg, 144.571297780, 1e-8);
        close(k.vfov_deg, 152.643625544, 1e-8);
        close(k.sensor_rel_azimuth_deg, 160.719211437, 1e-8);
        close(k.sensor_rel_elevation_deg, -168.792324834, 1e-8);
        close(k.sensor_rel_roll_deg, 176.865437649, 1e-8);
        close(k.slant_range_m, 68590.983299, 1e-5);
        close(k.frame_center_lat, -10.542388633, 1e-8);
        close(k.frame_center_lon, 29.157890123, 1e-8);
        close(k.frame_center_elev_m, 3216.037232, 1e-5);
        assert_eq!(k.ls_version, Some(11));
    }

    #[test]
    fn out_of_range_is_none_not_zero() {
        let p = raw(&[(6, &[0x80, 0x00]), (13, &[0x80, 0, 0, 0]), (14, &[0, 0, 0, 0])]);
        let (k, _) = decode(&p).unwrap();
        assert_eq!(k.platform_pitch_deg, None);
        assert_eq!(k.sensor_lat, None);
        assert_eq!(k.sensor_lon, Some(0.0));
    }

    #[test]
    fn checksum_key_and_length_are_checked() {
        let mut p = raw(&[(5, &[0x71, 0xC2])]);
        let last = p.len() - 1;
        p[last] ^= 1;
        assert!(matches!(decode(&p), Err(KlvError::Checksum { .. })));
        let mut q = raw(&[(5, &[0x71, 0xC2])]);
        q[3] = 0;
        assert_eq!(decode(&q), Err(KlvError::WrongKey));
        let r = raw(&[(5, &[0x71, 0xC2])]);
        assert_eq!(decode(&r[..r.len() - 3]), Err(KlvError::Truncated));
        // A packet without the checksum item.
        let mut s = UAS_LS_KEY.to_vec();
        s.extend_from_slice(&[4, 5, 2, 0x71, 0xC2]);
        assert_eq!(decode(&s), Err(KlvError::NoChecksum));
    }

    #[test]
    fn unknown_and_malformed_tags_are_skipped() {
        // Tag 48 (security local set) is not read; tag 5 with 3 bytes is malformed; tag 200
        // (two-byte BER-OID 0x81 0x48) is unknown.
        let body = [48, 3, 1, 1, 1, 5, 3, 1, 2, 3, 13, 4, 0x55, 0x95, 0xB6, 0x6D, 0x81, 0x48, 2, 0, 0];
        let (k, _) = decode(&raw_body(&body)).unwrap();
        assert_eq!(k.unknown_tags, 2);
        assert_eq!(k.malformed_tags, vec![5]);
        assert!(k.sensor_lat.is_some());
    }

    #[test]
    fn offset_corners_are_added_to_the_frame_centre() {
        let off = |v: f64| (to_signed(Some(v), 16, 0.15) as i16).to_be_bytes();
        let (a, b, c, d) = (off(0.01), off(-0.02), off(0.03), off(-0.04));
        let p = raw(&[
            (23, &(to_signed(Some(9.0), 32, 180.0) as i32).to_be_bytes()),
            (24, &(to_signed(Some(38.7), 32, 360.0) as i32).to_be_bytes()),
            (26, &a),
            (27, &b),
            (28, &c),
            (29, &d),
            (30, &a),
            (31, &b),
            (32, &c),
            (33, &d),
        ]);
        let (k, _) = decode(&p).unwrap();
        let cs = k.corners.unwrap();
        assert!((cs[0].0 - 9.01).abs() < 1e-5 && (cs[0].1 - 38.68).abs() < 1e-5, "{cs:?}");
        assert!((cs[3].0 - 9.03).abs() < 1e-5 && (cs[3].1 - 38.66).abs() < 1e-5, "{cs:?}");
    }

    #[test]
    fn encode_then_decode_keeps_every_value() {
        let k = Klv {
            timestamp_us: Some(1_764_000_000_123_456),
            mission_id: Some("SW-03 patrol".into()),
            platform_designation: Some("SW-03".into()),
            image_source_sensor: Some("EO".into()),
            platform_heading_deg: Some(271.25),
            platform_pitch_deg: Some(-3.5),
            platform_roll_deg: Some(12.25),
            sensor_lat: Some(8.98123),
            sensor_lon: Some(38.75854),
            sensor_alt_m: Some(2512.0),
            hfov_deg: Some(48.0),
            vfov_deg: Some(27.0),
            sensor_rel_azimuth_deg: Some(355.0),
            sensor_rel_elevation_deg: Some(-45.0),
            sensor_rel_roll_deg: Some(0.0),
            slant_range_m: Some(512.5),
            target_width_m: Some(300.0),
            frame_center_lat: Some(8.9790),
            frame_center_lon: Some(38.7560),
            frame_center_elev_m: Some(2150.0),
            corners: Some([(8.98, 38.75), (8.98, 38.76), (8.97, 38.76), (8.97, 38.75)]),
            ls_version: Some(19),
            ..Default::default()
        };
        let bytes = encode(&k);
        let (d, n) = decode(&bytes).unwrap();
        assert_eq!(n, bytes.len());
        assert_eq!(d.timestamp_us, k.timestamp_us);
        assert_eq!(d.mission_id, k.mission_id);
        assert_eq!(d.ls_version, k.ls_version);
        close(d.platform_heading_deg, 271.25, 0.01);
        close(d.platform_pitch_deg, -3.5, 1e-6);
        close(d.platform_roll_deg, 12.25, 1e-6);
        close(d.sensor_lat, 8.98123, 1e-7);
        close(d.sensor_lon, 38.75854, 1e-7);
        close(d.sensor_alt_m, 2512.0, 0.2);
        close(d.hfov_deg, 48.0, 0.01);
        close(d.sensor_rel_azimuth_deg, 355.0, 1e-6);
        close(d.sensor_rel_elevation_deg, -45.0, 1e-6);
        close(d.slant_range_m, 512.5, 0.01);
        close(d.frame_center_elev_m, 2150.0, 0.2);
        let c = d.corners.unwrap();
        assert!((c[2].0 - 8.97).abs() < 1e-7 && (c[2].1 - 38.76).abs() < 1e-7);
        assert!(d.unknown_tags == 0 && d.malformed_tags.is_empty());
    }

    #[test]
    fn long_form_lengths_and_back_to_back_packets() {
        let k = Klv { mission_id: Some("x".repeat(200)), sensor_lat: Some(1.0), sensor_lon: Some(2.0), ..Default::default() };
        let one = encode(&k);
        assert_eq!(one[16], 0x81, "length over 127 uses the long form");
        let mut two = one.clone();
        two.extend_from_slice(&one);
        let (a, n) = decode(&two).unwrap();
        let (b, m) = decode(&two[n..]).unwrap();
        assert_eq!((n + m, a.mission_id.as_deref().map(str::len), b.sensor_lon), (two.len(), Some(200), a.sensor_lon));
    }
}
