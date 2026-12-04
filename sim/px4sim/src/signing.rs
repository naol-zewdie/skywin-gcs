//! MAVLink signing in the simulator, modelled on PX4's (`mavlink_sign_control`):
//!
//! - SETUP_SIGNING addressed to this aircraft stores the key (an all-zero key removes it).
//!   Once a key is held, a new SETUP_SIGNING must itself carry a valid signature.
//! - MAV_SIGN_CFG 0: signing off (nothing signed, everything accepted). 1 or 2: outgoing frames
//!   signed, and incoming frames refused unless validly signed with a newer timestamp than the
//!   last on their stream. Only RADIO_STATUS is accepted unsigned. (The simulator has no USB
//!   link, so 1 and 2 behave alike.)
//!
//! A refused frame is dropped before the vehicle sees it: an unsigned GCS heartbeat does not
//! count, so the GCS-loss failsafe triggers as it would on the aircraft.
//!
//! This is the simulator's model of PX4's behaviour, not evidence of it: check on Skywin's PX4
//! version in SITL and on the bench (plan section 11).

use skywin_proto::codec::Frame;
use skywin_proto::MavMessage;
use skywin_signing::frame::{self, Key, Signed};
use std::collections::HashMap;

#[derive(Debug, Default)]
pub struct SimSigning {
    pub key: Option<Key>,
    /// MAV_SIGN_CFG, copied from the parameters every tick.
    pub cfg: f32,
    /// Incoming frames dropped: unsigned, and signed but wrong (another key or a replay).
    pub rejected_unsigned: u32,
    pub rejected_bad: u32,
    /// Frames accepted with a valid signature.
    pub accepted_signed: u32,
    streams: HashMap<(u8, u8, u8), u64>,
    out_ts: u64,
}

impl SimSigning {
    /// Whether to accept a received frame. Handles SETUP_SIGNING itself.
    pub fn accept(&mut self, f: &Frame, system_id: u8) -> bool {
        let sign_cfg = self.cfg;
        let check = self.key.as_ref().map(|k| frame::check(&f.raw, k));
        let valid = match check {
            Some(Signed::Yes { valid: true, link_id, timestamp }) => {
                let last = self.streams.entry((link_id, f.system_id, f.component_id)).or_insert(0);
                if timestamp > *last {
                    *last = timestamp;
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if let Some(MavMessage::SETUP_SIGNING(s)) = &f.msg
            && s.target_system == system_id
        {
            // A first key may be set by anyone on the link; replacing a key needs the old one.
            if self.key.is_none() || valid {
                self.key = (s.secret_key != [0u8; 32]).then_some(s.secret_key);
                self.streams.clear();
                if valid {
                    self.accepted_signed += 1;
                }
                return false;
            }
            self.rejected_bad += 1;
            return false;
        }
        let enforce = sign_cfg >= 1.0 && self.key.is_some();
        if valid {
            self.accepted_signed += 1;
            return true;
        }
        if !enforce {
            return true;
        }
        if matches!(f.msg, Some(MavMessage::RADIO_STATUS(_))) && !frame::is_signed(&f.raw) {
            return true;
        }
        if frame::is_signed(&f.raw) {
            self.rejected_bad += 1;
        } else {
            self.rejected_unsigned += 1;
        }
        false
    }

    /// An outgoing frame: signed when a key is held and signing is on.
    pub fn outgoing(&mut self, raw: Vec<u8>, link_id: u8) -> Vec<u8> {
        let Some(key) = self.key.filter(|_| self.cfg >= 1.0) else { return raw };
        self.out_ts = frame::timestamp_now().max(self.out_ts + 1);
        frame::sign(&raw, &key, link_id, self.out_ts).unwrap_or(raw)
    }
}
