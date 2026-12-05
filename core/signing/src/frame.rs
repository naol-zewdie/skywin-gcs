//! Signing and checking raw MAVLink 2 frames (<https://mavlink.io/en/guide/message_signing.html>).
//!
//! Works on the bytes as they go over the link, so the core can sign anything it sends to an
//! aircraft: its own commands and heartbeats, and frames it forwards from QGroundControl.
//!
//! A signed frame is the unsigned frame with the SIGNED incompatibility flag set (which changes
//! the checksum), followed by 13 bytes: link id (1), timestamp (6, little-endian, in 10 µs
//! units since 1 January 2015 UTC) and signature (6): the first 6 bytes of
//! SHA-256(key ‖ header ‖ payload ‖ checksum ‖ link id ‖ timestamp).

use sha2::{Digest, Sha256};

pub type Key = [u8; 32];

const STX_V2: u8 = 0xFD;
const HEADER: usize = 10;
const CHECKSUM: usize = 2;
const SIGNATURE_BLOCK: usize = 13;
const IFLAG_SIGNED: u8 = 0x01;
/// 1 January 2015 00:00 UTC, in Unix seconds.
const EPOCH_2015_S: u64 = 1_420_070_400;

/// Timestamp for a signature now: 10 µs units since 1 January 2015 UTC.
pub fn timestamp_now() -> u64 {
    let us = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as u64).unwrap_or(0);
    us.saturating_sub(EPOCH_2015_S * 1_000_000) / 10
}

/// CRC-16/MCRF4XX as MAVLink uses it.
fn crc_accumulate(crc: u16, b: u8) -> u16 {
    let mut tmp = b ^ (crc & 0xFF) as u8;
    tmp ^= tmp << 4;
    let t = tmp as u16;
    (crc >> 8) ^ (t << 8) ^ (t << 3) ^ (t >> 4)
}

fn crc(data: &[u8], extra: u8) -> u16 {
    let c = data.iter().fold(0xFFFFu16, |c, b| crc_accumulate(c, *b));
    crc_accumulate(c, extra)
}

/// Length of the frame up to and including the checksum, when `raw` is a complete MAVLink 2
/// frame.
fn body_len(raw: &[u8]) -> Option<usize> {
    if raw.first() != Some(&STX_V2) || raw.len() < HEADER + CHECKSUM {
        return None;
    }
    let n = HEADER + raw[1] as usize + CHECKSUM;
    (raw.len() >= n).then_some(n)
}

fn message_id(raw: &[u8]) -> u32 {
    u32::from_le_bytes([raw[7], raw[8], raw[9], 0])
}

/// The message's CRC extra byte: from the dialect when the message is known, otherwise found
/// from the frame's own valid checksum (one of 256 values matches).
fn crc_extra(raw: &[u8], body: usize) -> Option<u8> {
    use skywin_proto::mavlink::Message;
    let end = body - CHECKSUM;
    let have = u16::from_le_bytes([raw[end], raw[end + 1]]);
    let known = skywin_proto::MavMessage::extra_crc(message_id(raw));
    if crc(&raw[1..end], known) == have {
        return Some(known);
    }
    (0..=255u8).find(|e| crc(&raw[1..end], *e) == have)
}

fn signature(key: &Key, signed_body: &[u8], link_id: u8, timestamp: u64) -> [u8; 6] {
    let mut h = Sha256::new();
    h.update(key);
    h.update(signed_body);
    h.update([link_id]);
    h.update(&timestamp.to_le_bytes()[..6]);
    let mut out = [0u8; 6];
    out.copy_from_slice(&h.finalize()[..6]);
    out
}

/// Sign a frame for `link_id` at `timestamp`. An unsigned MAVLink 2 frame gets the SIGNED flag
/// and a new checksum; an already signed one is signed again. `None` for MAVLink 1 frames
/// (which cannot be signed) and for incomplete or corrupt frames.
pub fn sign(raw: &[u8], key: &Key, link_id: u8, timestamp: u64) -> Option<Vec<u8>> {
    let body = body_len(raw)?;
    let mut out = raw[..body].to_vec();
    if out[2] & IFLAG_SIGNED == 0 {
        let extra = crc_extra(raw, body)?;
        out[2] |= IFLAG_SIGNED;
        let end = body - CHECKSUM;
        let c = crc(&out[1..end], extra);
        out[end..body].copy_from_slice(&c.to_le_bytes());
    }
    let sig = signature(key, &out, link_id, timestamp);
    out.push(link_id);
    out.extend_from_slice(&timestamp.to_le_bytes()[..6]);
    out.extend_from_slice(&sig);
    Some(out)
}

/// What a received frame carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signed {
    /// No signature (or a MAVLink 1 frame).
    No,
    /// A signature block: link id, timestamp, and whether it matches the key.
    Yes { link_id: u8, timestamp: u64, valid: bool },
}

/// Check a received frame against a key.
pub fn check(raw: &[u8], key: &Key) -> Signed {
    let Some(body) = body_len(raw) else { return Signed::No };
    if raw[2] & IFLAG_SIGNED == 0 {
        return Signed::No;
    }
    if raw.len() < body + SIGNATURE_BLOCK {
        return Signed::Yes { link_id: 0, timestamp: 0, valid: false };
    }
    let link_id = raw[body];
    let mut ts = [0u8; 8];
    ts[..6].copy_from_slice(&raw[body + 1..body + 7]);
    let timestamp = u64::from_le_bytes(ts);
    let valid = signature(key, &raw[..body], link_id, timestamp) == raw[body + 7..body + 13];
    Signed::Yes { link_id, timestamp, valid }
}

/// Whether a frame carries a signature block at all (whatever the key).
pub fn is_signed(raw: &[u8]) -> bool {
    body_len(raw).is_some_and(|_| raw[2] & IFLAG_SIGNED != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use skywin_proto::codec::{decode_datagram, encode};
    use skywin_proto::mavlink::dialects::common::*;
    use skywin_proto::MavMessage;

    const KEY: Key = [7u8; 32];

    fn arm() -> MavMessage {
        MavMessage::COMMAND_LONG(COMMAND_LONG_DATA {
            target_system: 1,
            target_component: 1,
            command: MavCmd::MAV_CMD_COMPONENT_ARM_DISARM,
            param1: 1.0,
            ..Default::default()
        })
    }

    #[test]
    fn signed_frames_decode_and_check() {
        let raw = encode(255, 190, 3, &arm());
        let signed = sign(&raw, &KEY, 2, 1_000_000).unwrap();
        assert_eq!(signed.len(), raw.len() + SIGNATURE_BLOCK);
        // Still a valid frame with the same message.
        let f = decode_datagram(&signed);
        assert_eq!(f.len(), 1, "the checksum was updated for the SIGNED flag");
        assert!(matches!(f[0].msg, Some(MavMessage::COMMAND_LONG(_))));
        assert_eq!(f[0].raw, signed, "the decoder keeps the signature");
        assert_eq!(check(&signed, &KEY), Signed::Yes { link_id: 2, timestamp: 1_000_000, valid: true });
        assert!(matches!(check(&signed, &[8u8; 32]), Signed::Yes { valid: false, .. }), "another key fails");
        assert_eq!(check(&raw, &KEY), Signed::No);
        assert!(is_signed(&signed) && !is_signed(&raw));
    }

    #[test]
    fn any_change_breaks_the_signature() {
        let signed = sign(&encode(255, 190, 3, &arm()), &KEY, 0, 42).unwrap();
        for i in [5, 12, signed.len() - 10, signed.len() - 1] {
            let mut t = signed.clone();
            t[i] ^= 0x01;
            assert!(!matches!(check(&t, &KEY), Signed::Yes { valid: true, .. }), "byte {i} changed");
        }
    }

    /// The same signature as the reference implementation (rust-mavlink's signing support).
    #[test]
    fn matches_the_reference_implementation() {
        use mavlink::{MAVLinkV2MessageRaw, MavHeader, SigningConfig, SigningData};
        let header = MavHeader { system_id: 255, component_id: 190, sequence: 9 };
        let mut r = MAVLinkV2MessageRaw::new();
        r.serialize_message_for_signing(header, &arm());
        let data = SigningData::from_config(SigningConfig::new(KEY, 4, true, false));
        data.sign_message(&mut r);
        let reference = r.raw_bytes().to_vec();
        // Re-sign our own unsigned encoding with the same link id and timestamp.
        let ts = u64::from_le_bytes({
            let mut b = [0u8; 8];
            b[..6].copy_from_slice(r.signature_timestamp_bytes());
            b
        });
        let ours = sign(&encode(255, 190, 9, &arm()), &KEY, 4, ts).unwrap();
        assert_eq!(ours, reference);
        // And the reference reader, refusing unsigned frames, accepts it with the key only.
        let read = |key: Key| {
            let verify = SigningData::from_config(SigningConfig::new(key, 0, false, false));
            let mut reader = mavlink::MavlinkReader::new(ours.as_slice());
            reader.read_message_signed::<MavMessage>(mavlink::MavlinkVersion::V2, Some(&verify)).is_ok()
        };
        assert!(read(KEY));
        assert!(!read([9u8; 32]));
    }

    #[test]
    fn unknown_messages_are_signed_too() {
        // A message id outside the dialect, with a checksum made with an unknown CRC extra.
        let mut raw = vec![STX_V2, 3, 0, 0, 0, 1, 1, 0x39, 0x30, 0x00, 1, 2, 3];
        let c = crc(&raw[1..], 123);
        raw.extend_from_slice(&c.to_le_bytes());
        let signed = sign(&raw, &KEY, 0, 5).unwrap();
        assert!(matches!(check(&signed, &KEY), Signed::Yes { valid: true, .. }));
        let end = signed.len() - SIGNATURE_BLOCK - CHECKSUM;
        assert_eq!(u16::from_le_bytes([signed[end], signed[end + 1]]), crc(&signed[1..end], 123));
    }

    #[test]
    fn mavlink1_and_corrupt_frames_are_not_signed() {
        assert!(sign(&[0xFE, 0, 0, 1, 1, 0, 0, 0], &KEY, 0, 1).is_none());
        let mut raw = encode(255, 190, 3, &arm());
        let n = raw.len();
        raw[n - 1] ^= 0xFF;
        assert!(sign(&raw, &KEY, 0, 1).is_none(), "a bad checksum is not made valid by signing");
        assert!(sign(&raw[..5], &KEY, 0, 1).is_none());
    }

    #[test]
    fn timestamps_count_from_2015() {
        let t = timestamp_now();
        // Late 2026 is a little under 12 years after 2015: about 3.7e13 units of 10 µs.
        assert!((3.0e13..6.0e13).contains(&(t as f64)), "{t}");
    }
}
