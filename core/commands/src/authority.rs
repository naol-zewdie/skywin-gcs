//! Command authority (MO-02): at most one holder (station + user) per aircraft.
//!
//! Phase 1 implements claim, release and commander take-over; request/handover between
//! stations arrive with the multi-station work in phase 4. Authority survives a client crash
//! for a grace period, then lapses.

use skywin_proto::api::AuthorityHolder;
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
pub struct Holder {
    pub station: String,
    pub username: String,
    pub session: String,
    pub since_utc_ms: u64,
    pub disconnected_at: Option<Instant>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorityError {
    HeldBy { station: String, username: String },
    NotHolder,
    Airborne,
}

impl std::fmt::Display for AuthorityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::HeldBy { station, username } => write!(f, "command authority is held by {username} at {station}"),
            Self::NotHolder => write!(f, "this station does not hold command authority"),
            Self::Airborne => write!(f, "authority cannot be released while the aircraft is armed or airborne"),
        }
    }
}

/// Lapsed authority, reported so it can be audited and alerted.
#[derive(Debug, Clone, PartialEq)]
pub struct Lapsed {
    pub aircraft: u8,
    pub holder: Holder,
}

#[derive(Debug)]
pub struct Authority {
    holders: HashMap<u8, Holder>,
    pub grace: Duration,
}

impl Authority {
    pub fn new(grace: Duration) -> Self {
        Self { holders: HashMap::new(), grace }
    }

    pub fn holder(&self, aircraft: u8) -> Option<&Holder> {
        self.holders.get(&aircraft)
    }

    /// Does this session's station+user hold authority? A reconnected client with a new
    /// session on the same station and user still holds it.
    pub fn holds(&self, aircraft: u8, station: &str, username: &str) -> bool {
        self.holders.get(&aircraft).is_some_and(|h| h.station == station && h.username == username)
    }

    pub fn claim(&mut self, aircraft: u8, station: &str, username: &str, session: &str) -> Result<(), AuthorityError> {
        match self.holders.get(&aircraft) {
            Some(h) if h.station == station && h.username == username => {}
            Some(h) => return Err(AuthorityError::HeldBy { station: h.station.clone(), username: h.username.clone() }),
            None => {}
        }
        self.holders.insert(
            aircraft,
            Holder {
                station: station.into(),
                username: username.into(),
                session: session.into(),
                since_utc_ms: skywin_proto::time::utc_ms(),
                disconnected_at: None,
            },
        );
        Ok(())
    }

    pub fn release(&mut self, aircraft: u8, station: &str, username: &str, airborne: bool) -> Result<Holder, AuthorityError> {
        if !self.holds(aircraft, station, username) {
            return Err(AuthorityError::NotHolder);
        }
        if airborne {
            return Err(AuthorityError::Airborne);
        }
        Ok(self.holders.remove(&aircraft).expect("holds() checked"))
    }

    /// Commander take-over: always succeeds, returns the previous holder to alert.
    pub fn take_over(&mut self, aircraft: u8, station: &str, username: &str, session: &str) -> Option<Holder> {
        let prev = self.holders.remove(&aircraft);
        self.claim(aircraft, station, username, session).expect("slot is free");
        prev.filter(|p| !(p.station == station && p.username == username))
    }

    /// A client's connection closed: its authority enters the grace period.
    pub fn disconnected(&mut self, session: &str, now: Instant) {
        for h in self.holders.values_mut().filter(|h| h.session == session) {
            h.disconnected_at.get_or_insert(now);
        }
    }

    /// The same station+user is back (possibly with a new session).
    pub fn reconnected(&mut self, station: &str, username: &str, session: &str) {
        for h in self.holders.values_mut().filter(|h| h.station == station && h.username == username) {
            h.disconnected_at = None;
            h.session = session.into();
        }
    }

    /// Remove holders whose grace period ended.
    pub fn expire(&mut self, now: Instant) -> Vec<Lapsed> {
        let grace = self.grace;
        let gone: Vec<u8> = self
            .holders
            .iter()
            .filter(|(_, h)| h.disconnected_at.is_some_and(|t| now.saturating_duration_since(t) >= grace))
            .map(|(a, _)| *a)
            .collect();
        gone.into_iter()
            .map(|a| Lapsed { aircraft: a, holder: self.holders.remove(&a).expect("listed") })
            .collect()
    }

    pub fn status(&self, aircraft: u8, now: Instant) -> Option<AuthorityHolder> {
        self.holders.get(&aircraft).map(|h| AuthorityHolder {
            station: h.station.clone(),
            username: h.username.clone(),
            disconnected: h.disconnected_at.is_some(),
            grace_left_ms: h
                .disconnected_at
                .map(|t| self.grace.saturating_sub(now.saturating_duration_since(t)).as_millis() as u64),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn claim_release_and_take_over() {
        let mut a = Authority::new(Duration::from_secs(15));
        a.claim(1, "pilot-1", "p1", "s1").unwrap();
        assert_eq!(
            a.claim(1, "pilot-2", "p2", "s2"),
            Err(AuthorityError::HeldBy { station: "pilot-1".into(), username: "p1".into() })
        );
        assert_eq!(a.release(1, "pilot-2", "p2", false), Err(AuthorityError::NotHolder));
        assert_eq!(a.release(1, "pilot-1", "p1", true), Err(AuthorityError::Airborne));
        let prev = a.take_over(1, "cmd-1", "c1", "s3").unwrap();
        assert_eq!(prev.station, "pilot-1");
        assert!(a.holds(1, "cmd-1", "c1") && !a.holds(1, "pilot-1", "p1"));
        a.release(1, "cmd-1", "c1", false).unwrap();
        assert!(a.holder(1).is_none());
    }

    #[test]
    fn crash_grace_period_then_lapse() {
        let t0 = Instant::now();
        let mut a = Authority::new(Duration::from_secs(15));
        a.claim(1, "pilot-1", "p1", "s1").unwrap();
        a.disconnected("s1", t0);
        assert!(a.expire(t0 + Duration::from_secs(10)).is_empty());
        assert!(a.holds(1, "pilot-1", "p1"), "kept during grace");
        assert_eq!(a.status(1, t0 + Duration::from_secs(10)).unwrap().grace_left_ms, Some(5000));
        let lapsed = a.expire(t0 + Duration::from_secs(15));
        assert_eq!(lapsed.len(), 1);
        assert!(a.holder(1).is_none());
    }

    #[test]
    fn reconnect_within_grace_keeps_authority() {
        let t0 = Instant::now();
        let mut a = Authority::new(Duration::from_secs(15));
        a.claim(1, "pilot-1", "p1", "s1").unwrap();
        a.disconnected("s1", t0);
        a.reconnected("pilot-1", "p1", "s9");
        assert!(a.expire(t0 + Duration::from_secs(60)).is_empty());
        assert_eq!(a.holder(1).unwrap().session, "s9");
    }

    #[derive(Debug, Clone)]
    enum Op {
        Claim(u8, usize),
        Release(u8, usize, bool),
        TakeOver(u8, usize),
        Disconnect(usize),
        Reconnect(usize),
        Advance(u64),
    }

    fn op() -> impl Strategy<Value = Op> {
        let ac = 1u8..3;
        let st = 0usize..3;
        prop_oneof![
            (ac.clone(), st.clone()).prop_map(|(a, s)| Op::Claim(a, s)),
            (ac.clone(), st.clone(), any::<bool>()).prop_map(|(a, s, b)| Op::Release(a, s, b)),
            (ac, st.clone()).prop_map(|(a, s)| Op::TakeOver(a, s)),
            st.clone().prop_map(Op::Disconnect),
            st.prop_map(Op::Reconnect),
            (0u64..20).prop_map(Op::Advance),
        ]
    }

    proptest! {
        /// MO-02: never two holders, and nobody but the holder can release.
        #[test]
        fn never_two_holders(ops in proptest::collection::vec(op(), 1..80)) {
            let stations = ["pilot-1", "pilot-2", "cmd-1"];
            let mut a = Authority::new(Duration::from_secs(15));
            let mut now = Instant::now();
            for o in ops {
                let before = a.holder(1).cloned();
                match o {
                    Op::Claim(ac, s) => { let _ = a.claim(ac, stations[s], stations[s], stations[s]); }
                    Op::Release(ac, s, air) => {
                        let holder_before = a.holder(ac).cloned();
                        let r = a.release(ac, stations[s], stations[s], air);
                        if r.is_err() { prop_assert_eq!(a.holder(ac).cloned(), holder_before); }
                    }
                    Op::TakeOver(ac, s) => { a.take_over(ac, stations[s], stations[s], stations[s]); }
                    Op::Disconnect(s) => a.disconnected(stations[s], now),
                    Op::Reconnect(s) => a.reconnected(stations[s], stations[s], stations[s]),
                    Op::Advance(secs) => { now += Duration::from_secs(secs); a.expire(now); }
                }
                for ac in 1u8..3 {
                    let holding = stations.iter().filter(|s| a.holds(ac, s, s)).count();
                    prop_assert!(holding <= 1, "two holders for aircraft {}", ac);
                }
                let _ = before;
            }
        }
    }
}
