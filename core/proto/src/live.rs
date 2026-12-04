//! The live feed from a station to the operations server (plan section 9, "Operations center
//! and remote viewing"): the station's snapshot a few times a second and its payload's video,
//! sent as one long HTTPS upload so the operations server can relay them to remote viewers.
//! The aircraft's stream crosses the station's uplink once, however many people watch.
//!
//! The body is a sequence of frames: a 1-byte kind, a 4-byte big-endian length, then that
//! many bytes.
//! - kind 1, snapshot: the station's snapshot message as JSON (`{"type":"snapshot",...}`);
//! - kind 2, video: aircraft (1 byte), flags (1 byte, bit 0 = key frame), presentation time
//!   at 90 kHz (8 bytes, big-endian; all ones when unknown), then the H.264 access unit as
//!   Annex B.

pub const KIND_SNAPSHOT: u8 = 1;
pub const KIND_VIDEO: u8 = 2;
/// Larger frames are refused: a snapshot or one access unit is far smaller.
pub const MAX_FRAME: usize = 8 << 20;

const NO_PTS: u64 = u64::MAX;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveFrame {
    Snapshot(Vec<u8>),
    Video { aircraft: u8, key: bool, pts: Option<u64>, data: Vec<u8> },
}

pub fn encode(f: &LiveFrame) -> Vec<u8> {
    let (kind, body) = match f {
        LiveFrame::Snapshot(json) => (KIND_SNAPSHOT, json.clone()),
        LiveFrame::Video { aircraft, key, pts, data } => {
            let mut b = Vec::with_capacity(10 + data.len());
            b.push(*aircraft);
            b.push(u8::from(*key));
            b.extend_from_slice(&pts.unwrap_or(NO_PTS).to_be_bytes());
            b.extend_from_slice(data);
            (KIND_VIDEO, b)
        }
    };
    let mut out = Vec::with_capacity(5 + body.len());
    out.push(kind);
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

/// Reassembles frames from a byte stream that arrives in arbitrary pieces.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
}

impl Decoder {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// The next complete frame, `Ok(None)` when more bytes are needed. An error means the
    /// stream is corrupt and must be dropped. Unknown kinds are skipped (newer stations).
    pub fn next_frame(&mut self) -> Result<Option<LiveFrame>, String> {
        loop {
            if self.buf.len() < 5 {
                return Ok(None);
            }
            let kind = self.buf[0];
            let len = u32::from_be_bytes([self.buf[1], self.buf[2], self.buf[3], self.buf[4]]) as usize;
            if len > MAX_FRAME {
                return Err(format!("frame of {len} bytes is too large"));
            }
            if self.buf.len() < 5 + len {
                return Ok(None);
            }
            let body: Vec<u8> = self.buf.drain(..5 + len).skip(5).collect();
            match kind {
                KIND_SNAPSHOT => return Ok(Some(LiveFrame::Snapshot(body))),
                KIND_VIDEO => {
                    if body.len() < 10 {
                        return Err("video frame shorter than its header".into());
                    }
                    let pts = u64::from_be_bytes(body[2..10].try_into().expect("8 bytes"));
                    return Ok(Some(LiveFrame::Video {
                        aircraft: body[0],
                        key: body[1] & 1 == 1,
                        pts: (pts != NO_PTS).then_some(pts),
                        data: body[10..].to_vec(),
                    }));
                }
                _ => continue,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_survive_any_split() {
        let frames = vec![
            LiveFrame::Snapshot(br#"{"type":"snapshot"}"#.to_vec()),
            LiveFrame::Video { aircraft: 3, key: true, pts: Some(90_000), data: vec![0, 0, 0, 1, 0x65, 1, 2, 3] },
            LiveFrame::Video { aircraft: 3, key: false, pts: None, data: vec![] },
        ];
        let mut bytes: Vec<u8> = frames.iter().flat_map(encode).collect();
        // A frame of a kind this server does not know is skipped.
        bytes.splice(0..0, [9, 0, 0, 0, 2, 7, 7]);
        for chunk in [1, 2, 3, 7, 1000] {
            let mut d = Decoder::default();
            let mut got = vec![];
            for piece in bytes.chunks(chunk) {
                d.push(piece);
                while let Some(f) = d.next_frame().unwrap() {
                    got.push(f);
                }
            }
            assert_eq!(got, frames, "chunks of {chunk}");
        }
    }

    #[test]
    fn corrupt_streams_are_refused() {
        let mut d = Decoder::default();
        d.push(&[KIND_SNAPSHOT, 0xff, 0xff, 0xff, 0xff]);
        assert!(d.next_frame().is_err());
        let mut d = Decoder::default();
        d.push(&[KIND_VIDEO, 0, 0, 0, 3, 1, 1, 1]);
        assert!(d.next_frame().is_err());
    }
}
