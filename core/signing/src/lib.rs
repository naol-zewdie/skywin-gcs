//! MAVLink 2 message signing with managed keys (plan section 11, SE-03).
//!
//! - [`frame`]: sign and check raw frames.
//! - [`store`]: one key per aircraft, stored encrypted, with a history.
//! - [`Signer`]: what the link manager uses. Every frame the core sends to an aircraft that
//!   has an active key is signed with it: commands, but also the GCS heartbeat and time sync,
//!   because an aircraft that enforces signing ignores unsigned ones and would declare the
//!   ground station lost. Frames from the aircraft are checked and counted, and a pending key
//!   becomes active as soon as the aircraft signs with it.

pub mod frame;
pub mod seal;
pub mod store;

use frame::Signed;
use skywin_proto::api::SigningState;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};
pub use store::{AircraftKeys, KeyMeta, KeyStore, Protect, StoreError};

/// Frames from an aircraft are counted over this window.
const WINDOW: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Seen {
    Valid,
    Invalid,
    Unsigned,
}

/// A pending key that the aircraft was seen using, now active.
#[derive(Debug, Clone, PartialEq)]
pub struct Promoted {
    pub aircraft: u8,
    pub key: KeyMeta,
}

pub struct Signer {
    store: Mutex<KeyStore>,
    /// Last timestamp put on an outgoing frame; strictly increasing.
    out_ts: Mutex<u64>,
    /// Last valid timestamp per (link id, system, component) from aircraft, against replays.
    streams: Mutex<HashMap<(u8, u8, u8), u64>>,
    seen: Mutex<HashMap<u8, VecDeque<(Instant, Seen)>>>,
}

fn now_ms() -> u64 {
    skywin_proto::time::utc_ms()
}

impl Signer {
    pub fn new(store: KeyStore) -> Self {
        Self { store: Mutex::new(store), out_ts: Mutex::new(0), streams: Mutex::new(HashMap::new()), seen: Mutex::new(HashMap::new()) }
    }

    /// Admin operations on the key file (generate, rotate, list).
    pub fn with_store<R>(&self, f: impl FnOnce(&mut KeyStore) -> R) -> R {
        f(&mut self.store.lock().unwrap())
    }

    fn next_ts(&self) -> u64 {
        let mut last = self.out_ts.lock().unwrap();
        *last = frame::timestamp_now().max(*last + 1);
        *last
    }

    /// The frame to send to `aircraft` over link `link_id`: signed with the aircraft's active
    /// key, or as it is when this station holds no active key for it. A MAVLink 1 frame cannot
    /// be signed and goes as it is (an aircraft enforcing signing will ignore it).
    pub fn sign_for(&self, aircraft: u8, link_id: u8, raw: &[u8]) -> Option<Vec<u8>> {
        let key = *self.store.lock().unwrap().active(aircraft)?.1;
        let signed = frame::sign(raw, &key, link_id, self.next_ts());
        if signed.is_none() {
            tracing::debug!(aircraft, "frame not signed (MAVLink 1 or malformed)");
        }
        signed
    }

    /// The same, signed with the pending key: for the SETUP_SIGNING that loads it, when the
    /// aircraft holds no key yet. Normally SETUP_SIGNING goes signed with the active key.
    pub fn pending_key(&self, aircraft: u8) -> Option<(String, frame::Key)> {
        self.store.lock().unwrap().pending(aircraft).map(|(id, k)| (id.to_string(), *k))
    }

    /// Check a frame received from an aircraft. Returns the key that became active when the
    /// aircraft is seen signing with its pending key.
    pub fn observe(&self, aircraft: u8, component: u8, raw: &[u8], now: Instant) -> Option<Promoted> {
        let mut store = self.store.lock().unwrap();
        if !store.has_keys(aircraft) {
            return None;
        }
        let (seen, promote) = match store.active(aircraft).map(|(_, k)| frame::check(raw, k)) {
            Some(Signed::No) => (Seen::Unsigned, false),
            None if !frame::is_signed(raw) => (Seen::Unsigned, false),
            Some(Signed::Yes { valid: true, link_id, timestamp }) => (self.fresh(link_id, aircraft, component, timestamp), false),
            _ => match store.pending(aircraft).map(|(_, k)| frame::check(raw, k)) {
                Some(Signed::Yes { valid: true, link_id, timestamp }) => {
                    // The first frame under the new key: timestamps under the old key say
                    // nothing about it. Later frames are checked against this one.
                    self.streams.lock().unwrap().retain(|(_, s, _), _| *s != aircraft);
                    let s = self.fresh(link_id, aircraft, component, timestamp);
                    (s, s == Seen::Valid)
                }
                _ => (Seen::Invalid, false),
            },
        };
        {
            let mut all = self.seen.lock().unwrap();
            let q = all.entry(aircraft).or_default();
            q.push_back((now, seen));
            while q.front().is_some_and(|(t, _)| now.saturating_duration_since(*t) > WINDOW) {
                q.pop_front();
            }
        }
        if !promote {
            return None;
        }
        match store.promote(aircraft, now_ms()) {
            Ok(Some(key)) => Some(Promoted { aircraft, key }),
            Ok(None) => None,
            Err(e) => {
                tracing::error!(error = %e, aircraft, "the aircraft signs with its new key, but the key file could not be updated");
                None
            }
        }
    }

    /// A valid signature must also be newer than the last one on its stream (no replays).
    fn fresh(&self, link_id: u8, aircraft: u8, component: u8, timestamp: u64) -> Seen {
        let mut streams = self.streams.lock().unwrap();
        let last = streams.entry((link_id, aircraft, component)).or_insert(0);
        if timestamp <= *last {
            return Seen::Invalid;
        }
        *last = timestamp;
        Seen::Valid
    }

    /// Promote the pending key by hand: an admin confirms it is on the aircraft (for an
    /// aircraft that does not sign its own messages).
    pub fn confirm_loaded(&self, aircraft: u8) -> Result<Option<KeyMeta>, StoreError> {
        let r = self.store.lock().unwrap().promote(aircraft, now_ms())?;
        if r.is_some() {
            self.streams.lock().unwrap().retain(|(_, s, _), _| *s != aircraft);
        }
        Ok(r)
    }

    /// Keys and the aircraft's recent frames. `enforce` (the aircraft's MAV_SIGN_CFG) is
    /// filled in by the caller from the parameter cache.
    pub fn state(&self, aircraft: u8, now: Instant) -> SigningState {
        let store = self.store.lock().unwrap();
        let mut s = SigningState {
            key_id: store.active(aircraft).map(|(id, _)| id.to_string()),
            pending_key_id: store.pending(aircraft).map(|(id, _)| id.to_string()),
            ..Default::default()
        };
        if let Some(q) = self.seen.lock().unwrap().get(&aircraft) {
            for (t, seen) in q {
                if now.saturating_duration_since(*t) <= WINDOW {
                    match seen {
                        Seen::Valid => s.valid += 1,
                        Seen::Invalid => s.invalid += 1,
                        Seen::Unsigned => s.unsigned += 1,
                    }
                }
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skywin_proto::codec::encode;
    use skywin_proto::mavlink::dialects::common::*;
    use skywin_proto::MavMessage;

    fn signer(name: &str) -> Signer {
        let d = std::env::temp_dir().join(format!("skywin-signer-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        Signer::new(KeyStore::open(&d.join("keys.json"), Protect::Passphrase("long enough passphrase".into())).unwrap())
    }

    fn hb(seq: u8) -> Vec<u8> {
        encode(1, 1, seq, &MavMessage::HEARTBEAT(HEARTBEAT_DATA::default()))
    }

    #[test]
    fn frames_are_signed_only_with_an_active_key() {
        let s = signer("sign");
        assert!(s.sign_for(1, 0, &hb(0)).is_none(), "no key: sent as it is");
        s.with_store(|k| k.generate(1, "admin", 0)).unwrap();
        assert!(s.sign_for(1, 0, &hb(0)).is_none(), "pending only: not yet");
        s.confirm_loaded(1).unwrap();
        let key = s.with_store(|k| *k.active(1).unwrap().1);
        let a = s.sign_for(1, 3, &hb(0)).unwrap();
        let b = s.sign_for(1, 3, &hb(1)).unwrap();
        let ts = |raw: &[u8]| match frame::check(raw, &key) {
            Signed::Yes { valid: true, timestamp, link_id: 3 } => timestamp,
            other => panic!("{other:?}"),
        };
        assert!(ts(&b) > ts(&a), "timestamps strictly increase");
        assert!(s.sign_for(2, 0, &hb(0)).is_none(), "keys are per aircraft");
    }

    #[test]
    fn aircraft_frames_are_counted_and_a_pending_key_is_promoted_when_used() {
        let s = signer("observe");
        let t = Instant::now();
        assert!(s.observe(1, 1, &hb(0), t).is_none());
        assert_eq!(s.state(1, t), SigningState::default(), "no key: nothing counted");

        let k1 = s.with_store(|k| k.generate(1, "admin", 0)).unwrap();
        let (_, key1) = s.pending_key(1).unwrap();
        // The aircraft still sends unsigned: counted, nothing promoted.
        assert!(s.observe(1, 1, &hb(1), t).is_none());
        // It signs with the new key: promoted.
        let p = s.observe(1, 1, &frame::sign(&hb(2), &key1, 0, 100).unwrap(), t).unwrap();
        assert_eq!(p.key.id, k1.id);
        assert_eq!(s.state(1, t).key_id.as_deref(), Some(k1.id.as_str()));
        // A replayed frame (same timestamp) and a frame signed with another key are invalid.
        assert!(s.observe(1, 1, &frame::sign(&hb(3), &key1, 0, 100).unwrap(), t).is_none());
        s.observe(1, 1, &frame::sign(&hb(4), &[9u8; 32], 0, 200).unwrap(), t);
        s.observe(1, 1, &frame::sign(&hb(5), &key1, 0, 300).unwrap(), t);
        let st = s.state(1, t);
        assert_eq!((st.valid, st.invalid, st.unsigned), (2, 2, 1), "{st:?}");
        // Old observations leave the window.
        assert_eq!(s.state(1, t + Duration::from_secs(11)), SigningState { key_id: Some(k1.id.clone()), ..Default::default() });

        // Rotation: the old key still checks until the aircraft signs with the new one.
        let k2 = s.with_store(|k| k.rotate(1, "admin", "test", 1)).unwrap();
        let (_, key2) = s.pending_key(1).unwrap();
        assert!(s.observe(1, 1, &frame::sign(&hb(6), &key1, 0, 400).unwrap(), t).is_none());
        assert_eq!(s.observe(1, 1, &frame::sign(&hb(7), &key2, 0, 50).unwrap(), t).unwrap().key.id, k2.id, "a new key starts its own timestamps");
        let signed = s.sign_for(1, 0, &hb(8)).unwrap();
        assert!(matches!(frame::check(&signed, &key2), Signed::Yes { valid: true, .. }), "outgoing frames switch to the new key");
    }
}
