//! A small MPEG-TS muxer: one program with H.264 video and KLV metadata. It stands in for a
//! payload's encoder in the simulator and the tests; ffprobe checks its output.

use crate::ts::{crc32, PACKET};

const PMT_PID: u16 = 0x1000;
pub const VIDEO_PID: u16 = 0x100;
pub const KLV_PID: u16 = 0x101;

/// How the KLV stream is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KlvForm {
    /// Stream type 0x15, stream id 0xFC, KLV in metadata access-unit cells (MISB ST 1402
    /// synchronous metadata).
    Sync,
    /// Stream type 0x06 with registration "KLVA", stream id 0xBD (asynchronous).
    Async,
}

pub struct Muxer {
    form: KlvForm,
    cc: [u8; 4],
    cell_seq: u8,
}

impl Muxer {
    pub fn new(form: KlvForm) -> Self {
        Self { form, cc: [0; 4], cell_seq: 0 }
    }

    /// PAT and PMT. Send them before the first frame and then every key frame or so.
    pub fn tables(&mut self) -> Vec<u8> {
        let pat = section(0x00, 1, &[0x00, 0x01, 0xe0 | (PMT_PID >> 8) as u8, PMT_PID as u8]);
        let (klv_type, klv_desc): (u8, Vec<u8>) = match self.form {
            KlvForm::Async => (0x06, vec![0x05, 4, b'K', b'L', b'V', b'A']),
            // metadata_descriptor: application format 0x0100, format 0xFF + "KLVA", service 0,
            // no decoder config.
            KlvForm::Sync => (0x15, vec![0x26, 9, 0x01, 0x00, 0xff, b'K', b'L', b'V', b'A', 0x00, 0x0f]),
        };
        let mut body = vec![0xe0 | (VIDEO_PID >> 8) as u8, VIDEO_PID as u8, 0xf0, 0x00];
        body.extend_from_slice(&[0x1b, 0xe0 | (VIDEO_PID >> 8) as u8, VIDEO_PID as u8, 0xf0, 0x00]);
        body.extend_from_slice(&[klv_type, 0xe0 | (KLV_PID >> 8) as u8, KLV_PID as u8, 0xf0, klv_desc.len() as u8]);
        body.extend_from_slice(&klv_desc);
        let pmt = section(0x02, 1, &body);
        let mut out = self.packets(0, &pat, None);
        out.extend(self.packets(PMT_PID, &pmt, None));
        out
    }

    /// One H.264 access unit (Annex B), with a PCR on its first packet.
    pub fn video(&mut self, pts: u64, annexb: &[u8]) -> Vec<u8> {
        let pes = pes(0xe0, pts, annexb, true);
        self.packets(VIDEO_PID, &pes, Some(pts.saturating_sub(9000) * 300))
    }

    /// One or more complete KLV packets for this presentation time.
    pub fn klv(&mut self, pts: u64, klv: &[u8]) -> Vec<u8> {
        let pes = match self.form {
            KlvForm::Async => pes(0xbd, pts, klv, false),
            KlvForm::Sync => {
                self.cell_seq = self.cell_seq.wrapping_add(1);
                let mut cell = vec![0x00, self.cell_seq, 0xdf];
                cell.extend_from_slice(&(klv.len() as u16).to_be_bytes());
                cell.extend_from_slice(klv);
                pes(0xfc, pts, &cell, false)
            }
        };
        self.packets(KLV_PID, &pes, None)
    }

    /// Split a PES packet or PSI section into transport packets.
    fn packets(&mut self, pid: u16, data: &[u8], pcr: Option<u64>) -> Vec<u8> {
        let slot = match pid {
            0 => 0,
            PMT_PID => 1,
            VIDEO_PID => 2,
            _ => 3,
        };
        let mut out = Vec::with_capacity(data.len() / 184 * PACKET + 2 * PACKET);
        let mut rest = data;
        let mut first = true;
        while first || !rest.is_empty() {
            // Adaptation field (without its length byte): flags, then the PCR when asked.
            let mut af: Option<Vec<u8>> = match (first, pcr) {
                (true, Some(pcr)) => {
                    let (base, ext) = (pcr / 300, pcr % 300);
                    Some(vec![0x10, (base >> 25) as u8, (base >> 17) as u8, (base >> 9) as u8, (base >> 1) as u8, ((base & 1) << 7) as u8 | 0x7e | (ext >> 8) as u8, ext as u8])
                }
                _ => None,
            };
            let room = 184 - af.as_ref().map_or(0, |a| 1 + a.len());
            let n = rest.len().min(room);
            if n < room {
                // Stuff the adaptation field so the payload ends exactly at the packet end.
                let total = 184 - n;
                let mut a = af.take().unwrap_or_default();
                if total > 1 {
                    if a.is_empty() {
                        a.push(0x00);
                    }
                    a.resize(total - 1, 0xff);
                }
                af = Some(a);
            }
            let mut p = [0xffu8; PACKET];
            p[0] = 0x47;
            p[1] = (if first { 0x40 } else { 0 }) | ((pid >> 8) as u8 & 0x1f);
            p[2] = pid as u8;
            let cc = &mut self.cc[slot];
            p[3] = (if af.is_some() { 0x30 } else { 0x10 }) | *cc;
            *cc = (*cc + 1) & 0x0f;
            let mut o = 4;
            if let Some(a) = &af {
                p[4] = a.len() as u8;
                p[5..5 + a.len()].copy_from_slice(a);
                o = 5 + a.len();
            }
            p[o..o + n].copy_from_slice(&rest[..n]);
            rest = &rest[n..];
            first = false;
            out.extend_from_slice(&p);
        }
        out
    }
}

/// Split an H.264 Annex B stream into access units at each access unit delimiter (NAL type
/// 9). Encoders write one delimiter per frame when asked (x264: `aud=1`).
pub fn access_units(b: &[u8]) -> Vec<Vec<u8>> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 4 < b.len() {
        if b[i..i + 4] == [0, 0, 0, 1] && b[i + 4] & 0x1f == 9 {
            starts.push(i);
            i += 4;
        } else {
            i += 1;
        }
    }
    starts.push(b.len());
    starts.windows(2).map(|w| b[w[0]..w[1]].to_vec()).collect()
}

fn section(table_id: u8, id_ext: u16, body: &[u8]) -> Vec<u8> {
    let len = 5 + body.len() + 4;
    let mut s = vec![0x00, table_id, 0xb0 | (len >> 8) as u8, len as u8, (id_ext >> 8) as u8, id_ext as u8, 0xc1, 0x00, 0x00];
    s.extend_from_slice(body);
    let crc = crc32(&s[1..]);
    s.extend_from_slice(&crc.to_be_bytes());
    s
}

fn pes(stream_id: u8, pts: u64, body: &[u8], unbounded: bool) -> Vec<u8> {
    let len = 3 + 5 + body.len();
    let declared = if unbounded && len > 0xffff { 0 } else { len as u16 };
    let mut p = vec![0, 0, 1, stream_id, (declared >> 8) as u8, declared as u8, 0x80, 0x80, 5];
    p.extend_from_slice(&[
        0x21 | ((pts >> 29) & 0x0e) as u8,
        (pts >> 22) as u8,
        0x01 | ((pts >> 14) & 0xfe) as u8,
        (pts >> 7) as u8,
        0x01 | ((pts << 1) & 0xfe) as u8,
    ]);
    p.extend_from_slice(body);
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::klv;
    use crate::ts::{Demuxer, Unit, VideoCodec};

    fn frame(n: usize) -> Vec<u8> {
        // An Annex B access unit: delimiter, then a slice-like NAL of varying size.
        let mut f = vec![0, 0, 0, 1, 0x09, 0xf0, 0, 0, 0, 1, 0x65];
        f.extend((0..n).map(|i| (i % 251) as u8 | 1));
        f
    }

    fn stream(form: KlvForm) -> (Vec<u8>, Vec<Vec<u8>>, Vec<Vec<u8>>) {
        let mut m = Muxer::new(form);
        let mut out = m.tables();
        let (mut frames, mut klvs) = (Vec::new(), Vec::new());
        for i in 0..30u64 {
            let pts = 90_000 + i * 3600;
            if i % 10 == 0 {
                out.extend(m.tables());
            }
            let f = frame(100 + (i as usize * 997) % 5000);
            out.extend(m.video(pts, &f));
            frames.push(f);
            let k = klv::encode(&klv::Klv { timestamp_us: Some(1_000_000 + i * 40_000), sensor_lat: Some(8.98), sensor_lon: Some(38.75), ..Default::default() });
            out.extend(m.klv(pts, &k));
            klvs.push(k);
        }
        (out, frames, klvs)
    }

    fn demux_all(bytes: &[u8], chunk: usize) -> (Vec<Unit>, Demuxer) {
        let mut d = Demuxer::new();
        let mut units = Vec::new();
        for c in bytes.chunks(chunk) {
            units.extend(d.push(c));
        }
        units.extend(d.flush());
        (units, d)
    }

    #[test]
    fn every_frame_and_klv_packet_comes_back_in_both_forms() {
        for form in [KlvForm::Async, KlvForm::Sync] {
            let (bytes, frames, klvs) = stream(form);
            assert_eq!(bytes.len() % PACKET, 0);
            // Odd chunk sizes: units span pushes.
            let (units, d) = demux_all(&bytes, 1316 - 7);
            let got_frames: Vec<&Vec<u8>> = units.iter().filter_map(|u| if let Unit::Video { data, .. } = u { Some(data) } else { None }).collect();
            let got_klv: Vec<&Vec<u8>> = units.iter().filter_map(|u| if let Unit::Klv { data, .. } = u { Some(data) } else { None }).collect();
            assert_eq!(got_frames.len(), frames.len(), "{form:?}");
            assert!(got_frames.iter().zip(&frames).all(|(a, b)| *a == b), "{form:?}: frames differ");
            assert_eq!(got_klv.len(), klvs.len(), "{form:?}");
            assert!(got_klv.iter().zip(&klvs).all(|(a, b)| *a == b), "{form:?}: KLV differs");
            assert_eq!(d.video_codec(), Some(VideoCodec::H264));
            assert!(d.has_klv());
            assert_eq!((d.stats.cc_errors, d.stats.resync_bytes), (0, 0));
            let pts: Vec<u64> = units.iter().filter_map(|u| if let Unit::Video { pts, .. } = u { *pts } else { None }).collect();
            assert_eq!(pts.first(), Some(&90_000));
            assert!(pts.windows(2).all(|w| w[1] - w[0] == 3600));
        }
    }

    #[test]
    fn lost_packets_drop_only_the_damaged_units() {
        let (bytes, frames, _) = stream(KlvForm::Async);
        // Remove one packet in the middle of the video.
        let mut damaged = bytes.clone();
        let mut idx = None;
        for (n, p) in bytes.chunks(PACKET).enumerate().skip(40) {
            let pid = u16::from_be_bytes([p[1] & 0x1f, p[2]]);
            if pid == VIDEO_PID && p[1] & 0x40 == 0 {
                idx = Some(n);
                break;
            }
        }
        let n = idx.unwrap();
        damaged.drain(n * PACKET..(n + 1) * PACKET);
        // And some garbage the demuxer must skip.
        damaged.splice(PACKET * 10..PACKET * 10, [1u8, 2, 3, 0x47, 9]);
        let (units, d) = demux_all(&damaged, 188 * 7);
        let video = units.iter().filter(|u| matches!(u, Unit::Video { .. })).count();
        assert_eq!(video, frames.len() - 1, "one damaged frame dropped");
        assert_eq!(d.stats.cc_errors, 1);
        assert!(d.stats.resync_bytes >= 5);
        let klv = units.iter().filter(|u| matches!(u, Unit::Klv { .. })).count();
        assert!(klv >= 29, "KLV after the garbage still decodes: {klv}");
    }

    #[test]
    fn crc_of_a_section_with_its_crc_is_zero() {
        let s = section(0x00, 1, &[0, 1, 0xf0, 0]);
        assert_eq!(crc32(&s[1..]), 0);
    }
}
