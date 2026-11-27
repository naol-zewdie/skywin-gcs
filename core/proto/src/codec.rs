//! MAVLink framing. Frames keep their raw bytes so the router can forward them untouched and the
//! recorder can write a standard `.tlog` (which FlightLens reads).

use mavlink::dialects::common::MavMessage;
use mavlink::{MAVLinkMessageRaw, MAVLinkV2MessageRaw, MavHeader, MavlinkReader, MavlinkVersion, Message};

/// One received MAVLink frame.
#[derive(Debug, Clone)]
pub struct Frame {
    pub system_id: u8,
    pub component_id: u8,
    pub sequence: u8,
    pub message_id: u32,
    /// Decoded message, or `None` if the id is not in the common dialect (still routed/recorded).
    pub msg: Option<MavMessage>,
    /// The complete frame as received, including the start marker and checksum.
    pub raw: Vec<u8>,
}

impl Frame {
    /// The payload bytes (without header, checksum or signature).
    pub fn payload(&self) -> &[u8] {
        let (header, len) = match self.raw.first() {
            Some(&mavlink::MAV_STX_V2) => (10, *self.raw.get(1).unwrap_or(&0) as usize),
            Some(&mavlink::MAV_STX) => (6, *self.raw.get(1).unwrap_or(&0) as usize),
            _ => return &[],
        };
        self.raw.get(header..header + len).unwrap_or(&[])
    }
}

fn raw_bytes(raw: &MAVLinkMessageRaw) -> Vec<u8> {
    match raw {
        MAVLinkMessageRaw::V1(m) => m.raw_bytes().to_vec(),
        MAVLinkMessageRaw::V2(m) => m.raw_bytes().to_vec(),
    }
}

fn to_frame(raw: MAVLinkMessageRaw) -> Frame {
    let msg = MavMessage::parse(raw.version(), raw.message_id(), raw.payload()).ok();
    Frame {
        system_id: raw.system_id().min(255) as u8,
        component_id: raw.component_id(),
        sequence: raw.sequence(),
        message_id: raw.message_id(),
        msg,
        raw: raw_bytes(&raw),
    }
}

/// Decode every valid frame in one datagram (UDP may carry several). Corrupt bytes are skipped.
pub fn decode_datagram(buf: &[u8]) -> Vec<Frame> {
    let mut reader = MavlinkReader::new(buf);
    let mut out = Vec::new();
    loop {
        match reader.read_any_raw_message::<MavMessage>() {
            Ok(raw) => out.push(to_frame(raw)),
            Err(mavlink::error::MessageReadError::Io(_)) => break, // end of datagram
            Err(_) => continue,                                     // bad CRC etc.: keep scanning
        }
    }
    out
}

/// Streaming decoder for byte streams (serial, TCP). Blocks on the reader.
pub struct StreamDecoder<R: std::io::Read> {
    reader: MavlinkReader<R>,
}

impl<R: std::io::Read> StreamDecoder<R> {
    pub fn new(source: R) -> Self {
        Self { reader: MavlinkReader::new(source) }
    }

    /// Next valid frame; `Err` only on an I/O error (stream closed).
    pub fn next_frame(&mut self) -> std::io::Result<Frame> {
        loop {
            match self.reader.read_any_raw_message::<MavMessage>() {
                Ok(raw) => return Ok(to_frame(raw)),
                Err(mavlink::error::MessageReadError::Io(e)) => return Err(e),
                Err(_) => continue,
            }
        }
    }
}

/// Encode a message as a MAVLink 2 frame.
pub fn encode(system_id: u8, component_id: u8, sequence: u8, msg: &MavMessage) -> Vec<u8> {
    let mut raw = MAVLinkV2MessageRaw::new();
    raw.serialize_message(
        MavHeader { system_id: system_id as u32, component_id, sequence },
        msg,
    );
    raw.raw_bytes().to_vec()
}

/// Our identity on the MAVLink network: a GCS (system 255, component 190 = MAV_COMP_ID_MISSIONPLANNER).
pub const GCS_SYSTEM_ID: u8 = 255;
pub const GCS_COMPONENT_ID: u8 = 190;

/// Keeps a per-sender outgoing sequence counter.
#[derive(Debug, Default)]
pub struct Encoder {
    seq: u8,
    pub system_id: u8,
    pub component_id: u8,
}

impl Encoder {
    pub fn new(system_id: u8, component_id: u8) -> Self {
        Self { seq: 0, system_id, component_id }
    }

    pub fn gcs() -> Self {
        Self::new(GCS_SYSTEM_ID, GCS_COMPONENT_ID)
    }

    pub fn encode(&mut self, msg: &MavMessage) -> Vec<u8> {
        let bytes = encode(self.system_id, self.component_id, self.seq, msg);
        self.seq = self.seq.wrapping_add(1);
        bytes
    }
}

/// Name of the protocol version a frame used.
pub fn version_of(raw: &[u8]) -> Option<MavlinkVersion> {
    match raw.first() {
        Some(&mavlink::MAV_STX_V2) => Some(MavlinkVersion::V2),
        Some(&mavlink::MAV_STX) => Some(MavlinkVersion::V1),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mavlink::dialects::common::*;

    fn heartbeat() -> MavMessage {
        MavMessage::HEARTBEAT(HEARTBEAT_DATA {
            custom_mode: 0x0304_0000,
            mavtype: MavType::MAV_TYPE_QUADROTOR,
            autopilot: MavAutopilot::MAV_AUTOPILOT_PX4,
            base_mode: MavModeFlag::MAV_MODE_FLAG_CUSTOM_MODE_ENABLED,
            system_status: MavState::MAV_STATE_STANDBY,
            mavlink_version: 3,
        })
    }

    #[test]
    fn round_trip_keeps_header_and_raw_bytes() {
        let bytes = encode(7, 1, 42, &heartbeat());
        let frames = decode_datagram(&bytes);
        assert_eq!(frames.len(), 1);
        let f = &frames[0];
        assert_eq!((f.system_id, f.component_id, f.sequence, f.message_id), (7, 1, 42, 0));
        assert_eq!(f.raw, bytes);
        assert!(matches!(f.msg, Some(MavMessage::HEARTBEAT(_))));
    }

    #[test]
    fn several_frames_in_one_datagram_and_garbage_is_skipped() {
        let mut buf = vec![0x00, 0x13, 0xFD, 0x01];
        buf.extend(encode(1, 1, 0, &heartbeat()));
        buf.extend([0xAA; 5]);
        buf.extend(encode(1, 1, 1, &heartbeat()));
        let frames = decode_datagram(&buf);
        assert_eq!(frames.iter().map(|f| f.sequence).collect::<Vec<_>>(), vec![0, 1]);
    }

    #[test]
    fn corrupted_crc_is_rejected() {
        let mut bytes = encode(1, 1, 0, &heartbeat());
        let n = bytes.len();
        bytes[n - 1] ^= 0xFF;
        assert!(decode_datagram(&bytes).is_empty());
    }

    #[test]
    fn encoder_increments_sequence() {
        let mut e = Encoder::gcs();
        let a = decode_datagram(&e.encode(&heartbeat()));
        let b = decode_datagram(&e.encode(&heartbeat()));
        assert_eq!(b[0].sequence, a[0].sequence.wrapping_add(1));
        assert_eq!(a[0].system_id, GCS_SYSTEM_ID);
    }
}
