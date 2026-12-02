//! MPEG-TS demuxer (ADR 0005): finds the video and KLV streams through the PAT and PMT,
//! reassembles their PES packets and hands out H.264 access units and KLV packets with their
//! presentation time stamps.
//!
//! Feed it any number of bytes at a time (UDP datagrams usually hold seven 188-byte packets);
//! it keeps partial packets between calls and resynchronises on the 0x47 sync byte after
//! damage. Lost packets (continuity counter gaps) drop the PES packet they belong to.

use std::collections::HashMap;

pub const PACKET: usize = 188;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoCodec {
    H264,
    H265,
    Other(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Video(VideoCodec),
    /// Stream type 0x15: metadata in PES, with access-unit cells around the KLV.
    KlvSync,
    /// Stream type 0x06 with registration "KLVA": KLV directly in the PES payload.
    KlvAsync,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Unit {
    /// One video access unit (Annex B byte stream for H.264).
    Video { codec: VideoCodec, pts: Option<u64>, data: Vec<u8> },
    /// The KLV bytes of one PES packet: one or more complete KLV packets.
    Klv { pts: Option<u64>, data: Vec<u8> },
}

/// Counters for the operator's video status line.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct Stats {
    pub packets: u64,
    /// Bytes skipped to find the next sync byte.
    pub resync_bytes: u64,
    /// Continuity counter gaps (packets lost or reordered on the way).
    pub cc_errors: u64,
    pub video_units: u64,
    pub klv_units: u64,
}

struct Pes {
    kind: Kind,
    cc: Option<u8>,
    buf: Vec<u8>,
    /// False after a gap, until the next packet starting a PES.
    ok: bool,
}

#[derive(Default)]
pub struct Demuxer {
    pending: Vec<u8>,
    /// The last packet ended where a sync byte was found.
    synced: bool,
    pmt_pids: Vec<u16>,
    streams: HashMap<u16, Pes>,
    pub stats: Stats,
}

impl Demuxer {
    pub fn new() -> Self {
        Self::default()
    }

    /// The video codec of the program, once the PMT has been seen.
    pub fn video_codec(&self) -> Option<VideoCodec> {
        self.streams.values().find_map(|s| match s.kind {
            Kind::Video(c) => Some(c),
            _ => None,
        })
    }

    /// True once the PMT announces a KLV stream.
    pub fn has_klv(&self) -> bool {
        self.streams.values().any(|s| matches!(s.kind, Kind::KlvSync | Kind::KlvAsync))
    }

    pub fn push(&mut self, bytes: &[u8]) -> Vec<Unit> {
        self.pending.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut i = 0;
        while self.pending.len() - i >= PACKET {
            let left = self.pending.len() - i;
            // After damage a lone 0x47 is not trusted: the next packet must start with one too.
            let sync = self.pending[i] == 0x47 && (self.synced || left < 2 * PACKET || self.pending[i + PACKET] == 0x47);
            if !sync {
                self.stats.resync_bytes += 1;
                self.synced = false;
                i += 1;
                continue;
            }
            if !self.synced && left < 2 * PACKET && self.stats.packets > 0 {
                // Not enough bytes yet to confirm the new alignment.
                break;
            }
            self.synced = true;
            let p: [u8; PACKET] = self.pending[i..i + PACKET].try_into().unwrap();
            self.packet(&p, &mut out);
            i += PACKET;
        }
        self.pending.drain(..i);
        out
    }

    /// Hand out what is still buffered (end of a file).
    pub fn flush(&mut self) -> Vec<Unit> {
        let mut out = Vec::new();
        for s in self.streams.values_mut() {
            if s.ok
                && !s.buf.is_empty()
                && let Some(u) = finish(s.kind, &s.buf)
            {
                out.push(u);
            }
            s.buf.clear();
        }
        count(&mut self.stats, &out);
        out
    }

    fn packet(&mut self, p: &[u8; PACKET], out: &mut Vec<Unit>) {
        self.stats.packets += 1;
        let tei = p[1] & 0x80 != 0;
        let start = p[1] & 0x40 != 0;
        let pid = u16::from_be_bytes([p[1] & 0x1f, p[2]]);
        let afc = (p[3] >> 4) & 3;
        let cc = p[3] & 0x0f;
        if tei || pid == 0x1fff {
            return;
        }
        let mut off = 4;
        if afc & 2 != 0 {
            off += 1 + p[4] as usize;
        }
        if afc & 1 == 0 || off >= PACKET {
            return;
        }
        let payload = &p[off..];
        if pid == 0 {
            self.pat(start, payload);
            return;
        }
        if self.pmt_pids.contains(&pid) {
            self.pmt(start, payload);
            return;
        }
        let Some(s) = self.streams.get_mut(&pid) else { return };
        if let Some(prev) = s.cc
            && (prev + 1) & 0x0f != cc
            && prev != cc
        {
            self.stats.cc_errors += 1;
            s.ok = false;
        }
        if s.cc == Some(cc) && !start {
            // A duplicate packet, allowed by the standard: ignore.
            return;
        }
        s.cc = Some(cc);
        if start {
            if s.ok
                && !s.buf.is_empty()
                && let Some(u) = finish(s.kind, &s.buf)
            {
                count(&mut self.stats, std::slice::from_ref(&u));
                out.push(u);
            }
            s.buf.clear();
            s.ok = true;
        }
        if s.ok {
            s.buf.extend_from_slice(payload);
        }
    }

    fn pat(&mut self, start: bool, payload: &[u8]) {
        let Some(sec) = section(start, payload, 0x00) else { return };
        let mut pids = Vec::new();
        for e in sec.as_chunks::<4>().0 {
            let program = u16::from_be_bytes([e[0], e[1]]);
            if program != 0 {
                pids.push(u16::from_be_bytes([e[2] & 0x1f, e[3]]));
            }
        }
        self.pmt_pids = pids;
    }

    fn pmt(&mut self, start: bool, payload: &[u8]) {
        let Some(sec) = section(start, payload, 0x02) else { return };
        if sec.len() < 4 {
            return;
        }
        let info_len = (u16::from_be_bytes([sec[2] & 0x0f, sec[3]])) as usize;
        let mut i = 4 + info_len;
        while i + 5 <= sec.len() {
            let stream_type = sec[i];
            let pid = u16::from_be_bytes([sec[i + 1] & 0x1f, sec[i + 2]]);
            let es_len = u16::from_be_bytes([sec[i + 3] & 0x0f, sec[i + 4]]) as usize;
            let desc = sec.get(i + 5..i + 5 + es_len).unwrap_or(&[]);
            i += 5 + es_len;
            let kind = match stream_type {
                0x1b => Kind::Video(VideoCodec::H264),
                0x24 => Kind::Video(VideoCodec::H265),
                0x15 => Kind::KlvSync,
                0x06 if registered_klva(desc) => Kind::KlvAsync,
                0x01 | 0x02 | 0x10 => Kind::Video(VideoCodec::Other(stream_type)),
                _ => continue,
            };
            match self.streams.get(&pid) {
                Some(s) if s.kind == kind => {}
                _ => {
                    self.streams.insert(pid, Pes { kind, cc: None, buf: Vec::new(), ok: false });
                }
            }
        }
    }
}

fn count(stats: &mut Stats, units: &[Unit]) {
    for u in units {
        match u {
            Unit::Video { .. } => stats.video_units += 1,
            Unit::Klv { .. } => stats.klv_units += 1,
        }
    }
}

/// A complete PSI section in one packet (PAT and PMT fit one packet in practice), checked by
/// its CRC. Returns the bytes between the header and the CRC.
fn section(start: bool, payload: &[u8], table_id: u8) -> Option<&[u8]> {
    if !start {
        return None;
    }
    let pointer = *payload.first()? as usize;
    let s = payload.get(1 + pointer..)?;
    if *s.first()? != table_id {
        return None;
    }
    let len = (u16::from_be_bytes([*s.get(1)? & 0x0f, *s.get(2)?])) as usize;
    let whole = s.get(..3 + len)?;
    if len < 9 || crc32(whole) != 0 {
        return None;
    }
    // Skip table id ext, version, section numbers (5 bytes after the length); drop the CRC.
    whole.get(8..whole.len() - 4)
}

fn registered_klva(desc: &[u8]) -> bool {
    let mut i = 0;
    while i + 2 <= desc.len() {
        let (tag, len) = (desc[i], desc[i + 1] as usize);
        if tag == 0x05 && desc.get(i + 2..i + 6) == Some(b"KLVA") {
            return true;
        }
        i += 2 + len;
    }
    false
}

/// MPEG-2 CRC-32 (polynomial 0x04C11DB7, no reflection). Over a section including its CRC,
/// the result is 0.
pub fn crc32(b: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &x in b {
        crc ^= (x as u32) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 { (crc << 1) ^ 0x04c1_1db7 } else { crc << 1 };
        }
    }
    crc
}

/// Turn a reassembled PES packet into a unit.
fn finish(kind: Kind, pes: &[u8]) -> Option<Unit> {
    if pes.len() < 9 || pes[..3] != [0, 0, 1] {
        return None;
    }
    let flags = pes[7];
    let header_len = pes[8] as usize;
    let body = pes.get(9 + header_len..)?;
    let pts = (flags & 0x80 != 0).then(|| pts(&pes[9..14])).flatten();
    // A declared length (non-zero) trims padding after the packet.
    let declared = u16::from_be_bytes([pes[4], pes[5]]) as usize;
    let body = if declared > 0 { body.get(..(declared + 6).saturating_sub(9 + header_len).min(body.len()))? } else { body };
    match kind {
        Kind::Video(codec) => Some(Unit::Video { codec, pts, data: body.to_vec() }),
        Kind::KlvAsync => Some(Unit::Klv { pts, data: body.to_vec() }),
        Kind::KlvSync => Some(Unit::Klv { pts, data: metadata_cells(body) }),
    }
}

/// Stream type 0x15 carries metadata access-unit cells: a 5-byte header (service id,
/// sequence number, flags, 16-bit length) before each piece of KLV. Some encoders send bare
/// KLV anyway; that is recognised by the KLV key at the start.
fn metadata_cells(body: &[u8]) -> Vec<u8> {
    if body.starts_with(&crate::klv::UAS_LS_KEY[..4]) {
        return body.to_vec();
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i + 5 <= body.len() {
        let n = u16::from_be_bytes([body[i + 3], body[i + 4]]) as usize;
        let Some(cell) = body.get(i + 5..i + 5 + n) else { break };
        out.extend_from_slice(cell);
        i += 5 + n;
    }
    out
}

fn pts(b: &[u8]) -> Option<u64> {
    if b.len() < 5 {
        return None;
    }
    Some((((b[0] >> 1) & 0x07) as u64) << 30 | (b[1] as u64) << 22 | ((b[2] >> 1) as u64) << 15 | (b[3] as u64) << 7 | (b[4] >> 1) as u64)
}
