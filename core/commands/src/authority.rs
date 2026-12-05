//! Command authority (MO-02): at most one holder (station + user) per aircraft.
//!
//! Transfers (plan section 8):
//! * claim when nobody holds it; release on the ground;
//! * request: another station asks, the holder accepts or declines;
//! * handover: the holder offers to a named station, that station accepts or declines;
//! * commander take-over: immediate, for emergencies.
//!
//! A pending request or offer expires after [`TRANSFER_TTL`]. Authority survives a client
//! crash for a grace period, then lapses.

use skywin_proto::api::{AuthorityHolder, AuthorityTransfer, TransferKind, Text};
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
    NobodyHolds,
    NoTransfer,
    NotYours,
    SameStation,
}

/// How long a request or offer waits for an answer.
pub const TRANSFER_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq)]
pub struct Transfer {
    pub kind: TransferKind,
    pub from_station: String,
    pub from_user: String,
    pub from_session: String,
    /// Offers name the receiving station.
    pub to_station: Option<String>,
    pub created: Instant,
}

impl AuthorityError {
    /// The error for operators, translatable (NF-07). `camera` words it for camera authority.
    pub fn text(&self, camera: bool) -> Text {
        match (self, camera) {
            (Self::HeldBy { station, username }, false) => Text::new("command authority is held by {user} at {station}").var("user", username.as_str()).var("station", station.as_str()),
            (Self::HeldBy { station, username }, true) => Text::new("camera authority is held by {user} at {station}").var("user", username.as_str()).var("station", station.as_str()),
            (Self::NotHolder, false) => Text::new("this station does not hold command authority"),
            (Self::NotHolder, true) => Text::new("this station does not hold camera authority"),
            (Self::Airborne, _) => Text::new("authority cannot be released while the aircraft is armed or airborne"),
            (Self::NobodyHolds, false) => Text::new("nobody holds command authority; take it instead"),
            (Self::NobodyHolds, true) => Text::new("nobody holds camera authority; take it instead"),
            (Self::NoTransfer, _) => Text::new("there is no pending request or offer"),
            (Self::NotYours, _) => Text::new("this request or offer is not for this station"),
            (Self::SameStation, false) => Text::new("this station already holds command authority"),
            (Self::SameStation, true) => Text::new("this station already holds camera authority"),
        }
    }
}

impl std::fmt::Display for AuthorityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text(false).render())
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
    transfers: HashMap<u8, Transfer>,
    pub grace: Duration,
}

impl Authority {
    pub fn new(grace: Duration) -> Self {
        Self { holders: HashMap::new(), transfers: HashMap::new(), grace }
    }

    pub fn transfer(&self, aircraft: u8) -> Option<&Transfer> {
        self.transfers.get(&aircraft).filter(|t| t.created.elapsed() < TRANSFER_TTL)
    }

    /// Another station asks the holder for authority.
    pub fn request(&mut self, aircraft: u8, station: &str, username: &str, session: &str) -> Result<(), AuthorityError> {
        let h = self.holders.get(&aircraft).ok_or(AuthorityError::NobodyHolds)?;
        if h.station == station && h.username == username {
            return Err(AuthorityError::SameStation);
        }
        self.transfers.insert(
            aircraft,
            Transfer {
                kind: TransferKind::Request,
                from_station: station.into(),
                from_user: username.into(),
                from_session: session.into(),
                to_station: None,
                created: Instant::now(),
            },
        );
        Ok(())
    }

    /// The holder offers authority to a named station.
    pub fn offer(&mut self, aircraft: u8, station: &str, username: &str, session: &str, to_station: &str) -> Result<(), AuthorityError> {
        if !self.holds(aircraft, station, username) {
            return Err(AuthorityError::NotHolder);
        }
        if to_station == station {
            return Err(AuthorityError::SameStation);
        }
        self.transfers.insert(
            aircraft,
            Transfer {
                kind: TransferKind::Offer,
                from_station: station.into(),
                from_user: username.into(),
                from_session: session.into(),
                to_station: Some(to_station.into()),
                created: Instant::now(),
            },
        );
        Ok(())
    }

    /// Accept the pending transfer: the holder accepts a request, the named station accepts an
    /// offer. Returns the previous holder and the new one.
    pub fn accept(&mut self, aircraft: u8, station: &str, username: &str, session: &str) -> Result<(Holder, Holder), AuthorityError> {
        let t = self.transfer(aircraft).cloned().ok_or(AuthorityError::NoTransfer)?;
        let prev = self.holders.get(&aircraft).cloned().ok_or(AuthorityError::NobodyHolds)?;
        let next = match t.kind {
            TransferKind::Request => {
                if !(prev.station == station && prev.username == username) {
                    return Err(AuthorityError::NotYours);
                }
                // The requester's session at the time of the request.
                Holder { station: t.from_station, username: t.from_user, session: t.from_session, since_utc_ms: 0, disconnected_at: None }
            }
            TransferKind::Offer => {
                if t.to_station.as_deref() != Some(station) || prev.station != t.from_station {
                    return Err(AuthorityError::NotYours);
                }
                Holder { station: station.into(), username: username.into(), session: session.into(), since_utc_ms: 0, disconnected_at: None }
            }
        };
        let next = Holder { since_utc_ms: skywin_proto::time::utc_ms(), ..next };
        self.transfers.remove(&aircraft);
        self.holders.insert(aircraft, next.clone());
        Ok((prev, next))
    }

    /// Decline (or withdraw) the pending transfer. Allowed for both sides of it.
    pub fn decline(&mut self, aircraft: u8, station: &str, username: &str) -> Result<Transfer, AuthorityError> {
        let t = self.transfer(aircraft).cloned().ok_or(AuthorityError::NoTransfer)?;
        let initiator = t.from_station == station && t.from_user == username;
        let receiver = match t.kind {
            TransferKind::Request => self.holds(aircraft, station, username),
            TransferKind::Offer => t.to_station.as_deref() == Some(station),
        };
        if !(initiator || receiver) {
            return Err(AuthorityError::NotYours);
        }
        self.transfers.remove(&aircraft);
        Ok(t)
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
        self.transfers.remove(&aircraft);
        Ok(self.holders.remove(&aircraft).expect("holds() checked"))
    }

    /// Commander take-over: always succeeds, returns the previous holder to alert.
    pub fn take_over(&mut self, aircraft: u8, station: &str, username: &str, session: &str) -> Option<Holder> {
        let prev = self.holders.remove(&aircraft);
        self.transfers.remove(&aircraft);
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
        self.transfers.retain(|_, t| now.saturating_duration_since(t.created) < TRANSFER_TTL);
        gone.into_iter()
            .map(|a| {
                self.transfers.remove(&a);
                Lapsed { aircraft: a, holder: self.holders.remove(&a).expect("listed") }
            })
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
            transfer: self.transfer(aircraft).map(|t| AuthorityTransfer {
                kind: t.kind,
                from_station: t.from_station.clone(),
                from_user: t.from_user.clone(),
                to_station: t.to_station.clone(),
                expires_in_ms: TRANSFER_TTL.saturating_sub(now.saturating_duration_since(t.created)).as_millis() as u64,
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn errors_are_translatable_and_worded_for_camera_authority() {
        let held = AuthorityError::HeldBy { station: "pilot-2".into(), username: "abebe".into() };
        // The English shown before stays the same.
        assert_eq!(held.to_string(), "command authority is held by abebe at pilot-2");
        assert_eq!(held.text(false).tpl, "command authority is held by {user} at {station}");
        assert_eq!(held.text(true).render(), "camera authority is held by abebe at pilot-2");
        for e in [AuthorityError::NotHolder, AuthorityError::NobodyHolds, AuthorityError::SameStation] {
            assert!(e.text(true).render().contains("camera authority"), "{e}");
            assert!(e.text(false).render().contains("command authority"), "{e}");
        }
    }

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

    #[test]
    fn request_accept_decline() {
        let mut a = Authority::new(Duration::from_secs(15));
        assert_eq!(a.request(1, "pilot-2", "p2", "s2"), Err(AuthorityError::NobodyHolds));
        a.claim(1, "pilot-1", "p1", "s1").unwrap();
        assert_eq!(a.request(1, "pilot-1", "p1", "s1"), Err(AuthorityError::SameStation));
        a.request(1, "pilot-2", "p2", "s2").unwrap();
        // Only the holder accepts a request.
        assert_eq!(a.accept(1, "pilot-2", "p2", "s2"), Err(AuthorityError::NotYours));
        let (prev, next) = a.accept(1, "pilot-1", "p1", "s1").unwrap();
        assert_eq!((prev.station.as_str(), next.station.as_str(), next.session.as_str()), ("pilot-1", "pilot-2", "s2"));
        assert!(a.holds(1, "pilot-2", "p2") && a.transfer(1).is_none());
        // A declined request leaves authority where it was.
        a.request(1, "pilot-1", "p1", "s1").unwrap();
        a.decline(1, "pilot-2", "p2").unwrap();
        assert!(a.holds(1, "pilot-2", "p2") && a.transfer(1).is_none());
    }

    #[test]
    fn offer_to_a_named_station() {
        let mut a = Authority::new(Duration::from_secs(15));
        a.claim(1, "pilot-1", "p1", "s1").unwrap();
        assert_eq!(a.offer(1, "pilot-2", "p2", "s2", "pilot-3"), Err(AuthorityError::NotHolder));
        a.offer(1, "pilot-1", "p1", "s1", "pilot-2").unwrap();
        assert_eq!(a.accept(1, "pilot-3", "p3", "s3"), Err(AuthorityError::NotYours), "only the named station");
        assert_eq!(a.decline(1, "pilot-3", "p3"), Err(AuthorityError::NotYours));
        a.accept(1, "pilot-2", "p2", "s2").unwrap();
        assert!(a.holds(1, "pilot-2", "p2"));
    }

    #[test]
    fn take_over_cancels_a_pending_transfer() {
        let mut a = Authority::new(Duration::from_secs(15));
        a.claim(1, "pilot-1", "p1", "s1").unwrap();
        a.offer(1, "pilot-1", "p1", "s1", "pilot-2").unwrap();
        a.take_over(1, "cmd-1", "c1", "s3");
        assert_eq!(a.accept(1, "pilot-2", "p2", "s2"), Err(AuthorityError::NoTransfer));
        assert!(a.holds(1, "cmd-1", "c1"));
    }

    #[derive(Debug, Clone)]
    enum Op {
        Claim(u8, usize),
        Release(u8, usize, bool),
        TakeOver(u8, usize),
        Disconnect(usize),
        Reconnect(usize),
        Advance(u64),
        Request(u8, usize),
        Offer(u8, usize, usize),
        Accept(u8, usize),
        Decline(u8, usize),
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
            (1u8..3, 0usize..3).prop_map(|(a, s)| Op::Request(a, s)),
            (1u8..3, 0usize..3, 0usize..3).prop_map(|(a, s, t)| Op::Offer(a, s, t)),
            (1u8..3, 0usize..3).prop_map(|(a, s)| Op::Accept(a, s)),
            (1u8..3, 0usize..3).prop_map(|(a, s)| Op::Decline(a, s)),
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
                    Op::Request(ac, s) => { let _ = a.request(ac, stations[s], stations[s], stations[s]); }
                    Op::Offer(ac, s, t) => { let _ = a.offer(ac, stations[s], stations[s], stations[s], stations[t]); }
                    Op::Accept(ac, s) => { let _ = a.accept(ac, stations[s], stations[s], stations[s]); }
                    Op::Decline(ac, s) => { let _ = a.decline(ac, stations[s], stations[s]); }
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
