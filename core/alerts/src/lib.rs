//! Alert engine (UI-01): turns state and events into prioritised, de-duplicated alerts.
//!
//! Levels: 1 critical, 2 warning, 3 caution, 4 info (message log only).
//! Rules:
//! * duplicates merge into one alert with a count;
//! * every alert carries a recommended action and the raw source;
//! * level 1 and 2 stay until acknowledged *and* the condition has cleared;
//! * a cleared level 3 disappears once acknowledged or 30 s after it was last raised;
//! * a condition that returns after clearing raises the alert again (count + 1, unacknowledged).

use serde::Deserialize;
use skywin_proto::api::{Alert, AircraftState, FlightMode, LandedState, LinkRole, LinkState, LinkStatus, LogEntry, Text};
use skywin_vehicle::VehicleEvent;
use std::collections::{BTreeMap, VecDeque};

#[derive(Debug, Clone, Deserialize)]
pub struct AlertConfig {
    pub battery_warning_pct: f32,
    pub battery_critical_pct: f32,
    pub gps_min_satellites: u8,
    pub gps_max_hdop: f32,
    pub cell_spread_warning_v: f32,
}

impl Default for AlertConfig {
    fn default() -> Self {
        Self {
            battery_warning_pct: 30.0,
            battery_critical_pct: 15.0,
            gps_min_satellites: 6,
            gps_max_hdop: 2.5,
            cell_spread_warning_v: 0.2,
        }
    }
}

const LOG_LEN: usize = 300;
const CAUTION_LINGER_MS: u64 = 30_000;

/// A condition that holds right now.
struct Condition {
    key: String,
    level: u8,
    aircraft: Option<u8>,
    title: Text,
    action: Text,
    raw: Option<String>,
}

pub struct AlertEngine {
    cfg: AlertConfig,
    alerts: BTreeMap<String, Alert>,
    log: VecDeque<LogEntry>,
    next_id: u32,
    changed: bool,
}

fn mode_name(m: FlightMode) -> String {
    format!("{m:?}")
}

impl AlertEngine {
    pub fn new(cfg: AlertConfig) -> Self {
        Self { cfg, alerts: BTreeMap::new(), log: VecDeque::new(), next_id: 1, changed: false }
    }

    fn push_log(&mut self, now: u64, level: u8, aircraft: Option<u8>, text: Text) {
        self.log.push_back(LogEntry { t_utc_ms: now, level, aircraft, text: text.render(), text_tr: text });
        while self.log.len() > LOG_LEN {
            self.log.pop_front();
        }
        self.changed = true;
    }

    /// Raise or refresh an alert. `condition` alerts stay active until a later evaluation says
    /// otherwise; event alerts (`condition == false`) are inactive at once.
    fn raise(&mut self, now: u64, c: Condition, condition: bool) {
        self.push_log_if_new(now, &c);
        match self.alerts.get_mut(&c.key) {
            Some(a) => {
                let returning = !a.active;
                if !condition || returning {
                    a.count += 1;
                    a.acknowledged = false;
                    a.acknowledged_by = None;
                    a.last_utc_ms = now;
                    self.changed = true;
                }
                if a.level != c.level || a.title_tr != c.title || a.raw != c.raw {
                    a.level = c.level;
                    a.title = c.title.render();
                    a.action = c.action.render();
                    a.title_tr = c.title;
                    a.action_tr = c.action;
                    a.raw = c.raw;
                    self.changed = true;
                }
                a.active = condition;
            }
            None => {
                let id = self.next_id;
                self.next_id += 1;
                self.alerts.insert(
                    c.key.clone(),
                    Alert {
                        id,
                        key: c.key,
                        level: c.level,
                        aircraft: c.aircraft,
                        title: c.title.render(),
                        action: c.action.render(),
                        title_tr: c.title,
                        action_tr: c.action,
                        raw: c.raw,
                        count: 1,
                        first_utc_ms: now,
                        last_utc_ms: now,
                        active: condition,
                        acknowledged: false,
                        acknowledged_by: None,
                    },
                );
                self.changed = true;
            }
        }
    }

    fn push_log_if_new(&mut self, now: u64, c: &Condition) {
        let new = self.alerts.get(&c.key).is_none_or(|a| !a.active);
        if new {
            self.push_log(now, c.level, c.aircraft, c.title.clone());
        }
    }

    /// Discrete events from the vehicle state.
    pub fn on_event(&mut self, now: u64, ev: &VehicleEvent, name: &str) {
        match ev {
            VehicleEvent::Discovered { system_id } => {
                self.push_log(now, 4, Some(*system_id), Text::new("{name} connected").var("name", name))
            }
            VehicleEvent::ModeChanged { system_id, to, .. } => {
                self.push_log(now, 4, Some(*system_id), Text::new("{name}: mode {mode}").var("name", name).var("mode", mode_name(*to)))
            }
            VehicleEvent::ArmedChanged { system_id, armed } => self.push_log(
                now,
                4,
                Some(*system_id),
                if *armed { Text::new("{name} armed") } else { Text::new("{name} disarmed") }.var("name", name),
            ),
            VehicleEvent::LandedChanged { system_id, state } => {
                let s = match state {
                    LandedState::OnGround => Text::new("{name} on the ground"),
                    LandedState::Takeoff => Text::new("{name} taking off"),
                    LandedState::InAir => Text::new("{name} in the air"),
                    LandedState::Landing => Text::new("{name} landing"),
                    LandedState::Undefined => return,
                };
                self.push_log(now, 4, Some(*system_id), s.var("name", name))
            }
            VehicleEvent::StatusText { system_id, severity, text } => {
                // MAV_SEVERITY: 0-2 emergency/alert/critical, 3-4 error/warning, 5 notice, 6-7 info/debug.
                let level = match severity {
                    0..=2 => 1,
                    3 | 4 => 2,
                    5 => 3,
                    _ => 4,
                };
                if level == 4 {
                    self.push_log(now, 4, Some(*system_id), Text::new("{name}: {text}").var("name", name).var("text", text.as_str()));
                    return;
                }
                let (title, action) = explain_statustext(text);
                self.raise(
                    now,
                    Condition {
                        key: format!("px4:{system_id}:{text}"),
                        level,
                        aircraft: Some(*system_id),
                        title: Text::new("{name}: {title}").var("name", name).var("title", title),
                        action,
                        raw: Some(format!("PX4 [{}] {text}", severity_name(*severity))),
                    },
                    false,
                );
            }
            VehicleEvent::CommandAck { .. } => {}
        }
    }

    /// Re-evaluate every state-based condition. Call at the snapshot rate (10 Hz).
    pub fn evaluate(&mut self, now: u64, aircraft: &[AircraftState], links: &[LinkStatus]) {
        let mut holding: Vec<Condition> = Vec::new();
        for a in aircraft {
            self.conditions_for(a, links, &mut holding);
        }
        for l in links.iter().filter(|l| l.role != LinkRole::External) {
            match l.state {
                LinkState::Down => holding.push(Condition {
                    key: format!("link_down:{}", l.name),
                    level: 2,
                    aircraft: None,
                    title: Text::new("Link {link} down").var("link", l.name.as_str()),
                    action: Text::new("Check the radio, antenna and cable; the core keeps using any other link."),
                    raw: l.error.clone().or_else(|| l.last_rx_age_ms.map(|a| format!("nothing received for {:.1} s", a as f64 / 1000.0))),
                }),
                LinkState::Degraded => holding.push(Condition {
                    key: format!("link_degraded:{}", l.name),
                    level: 2,
                    aircraft: None,
                    title: Text::new("Link {link} degraded").var("link", l.name.as_str()),
                    action: Text::new("Keep the aircraft closer or improve antenna line of sight."),
                    raw: Some(format!(
                        "loss {} · RTT {}",
                        l.loss_pct.map_or("–".into(), |p| format!("{p:.0}%")),
                        l.latency_ms.map_or("–".into(), |r| format!("{r:.0} ms"))
                    )),
                }),
                _ => {}
            }
        }

        let holding_keys: Vec<String> = holding.iter().map(|c| c.key.clone()).collect();
        for c in holding {
            self.raise(now, c, true);
        }
        // Conditions that no longer hold.
        for a in self.alerts.values_mut() {
            let condition_based = !a.key.starts_with("px4:");
            if condition_based && a.active && !holding_keys.contains(&a.key) {
                a.active = false;
                self.changed = true;
            }
        }
        let before = self.alerts.len();
        self.alerts.retain(|_, a| {
            if a.active {
                return true;
            }
            match a.level {
                1 | 2 => !a.acknowledged,
                _ => !a.acknowledged && now.saturating_sub(a.last_utc_ms) < CAUTION_LINGER_MS,
            }
        });
        if self.alerts.len() != before {
            self.changed = true;
        }
    }

    fn conditions_for(&self, a: &AircraftState, links: &[LinkStatus], out: &mut Vec<Condition>) {
        let id = a.system_id;
        let n = &a.name;
        let cond = |key: &str, level: u8, title: Text, action: Text, raw: Option<String>| Condition {
            key: format!("{key}:{id}"),
            level,
            aircraft: Some(id),
            title: title.var("name", n.as_str()),
            action,
            raw,
        };
        if !a.connected {
            out.push(cond(
                "aircraft_lost",
                1,
                Text::new("{name}: no telemetry"),
                Text::new("PX4's link-loss failsafe acts on its own. Check radios and antennas; have QGroundControl ready as backup."),
                a.heartbeat.age_ms.map(|ms| format!("last heartbeat {:.1} s ago", ms as f64 / 1000.0)),
            ));
            return; // everything else is stale; do not raise alerts on old values
        }
        let airborne = !matches!(a.landed, Some(LandedState::OnGround)) && a.armed == Some(true);

        if let Some(link) = &a.active_link
            && links.iter().any(|l| &l.name == link && l.role == LinkRole::Backup) {
                out.push(cond(
                    "on_backup",
                    3,
                    Text::new("{name}: flying on backup link {link}").var("link", link.as_str()),
                    Text::new("The primary link is not reaching the aircraft. Check it before the backup degrades."),
                    None,
                ));
            }

        if !a.battery.stale {
            if let Some(p) = a.battery_pct {
                let raw = Some(format!("{p:.0}%{}", a.battery_v.map_or(String::new(), |v| format!(" · {v:.2} V"))));
                if p <= self.cfg.battery_critical_pct {
                    out.push(cond("battery_critical", 1, Text::new("{name}: battery critical {pct}").var("pct", format!("{p:.0}%")), Text::new("Land now."), raw));
                } else if p <= self.cfg.battery_warning_pct {
                    out.push(cond(
                        "battery_low",
                        2,
                        Text::new("{name}: battery low {pct}").var("pct", format!("{p:.0}%")),
                        Text::new("Return home and land soon."),
                        raw,
                    ));
                }
            }
            if let Some(s) = a.cell_spread_v
                && s >= self.cfg.cell_spread_warning_v {
                    out.push(cond(
                        "cell_spread",
                        if airborne { 2 } else { 3 },
                        Text::new("{name}: battery cell imbalance {v}").var("v", format!("{s:.2} V")),
                        Text::new("Do not take off on this pack; land and inspect it."),
                        None,
                    ));
                }
        }

        if !a.gps.stale {
            let bad_fix = a.gps_fix_ok == Some(false);
            let few = a.satellites.is_some_and(|s| s < self.cfg.gps_min_satellites);
            let hdop = a.hdop.is_some_and(|h| h > self.cfg.gps_max_hdop);
            if bad_fix || few || hdop {
                out.push(cond(
                    "gps_degraded",
                    if airborne { 2 } else { 3 },
                    Text::new("{name}: GPS degraded"),
                    if airborne { Text::new("Expect position drift; consider returning or landing.") } else { Text::new("Wait for a 3D fix with enough satellites before arming.") },
                    Some(format!(
                        "fix {} · {} sats · HDOP {}",
                        a.gps_fix.clone().unwrap_or("?".into()),
                        a.satellites.map_or("?".into(), |s| s.to_string()),
                        a.hdop.map_or("?".into(), |h| format!("{h:.1}"))
                    )),
                ));
            }
        } else if a.gps.age_ms.is_some() {
            out.push(cond("gps_stale", if airborne { 2 } else { 3 }, Text::new("{name}: GPS data stale"), Text::new("Check the GPS receiver."), None));
        }

        if !a.health.stale {
            for s in a.sensors.iter().filter(|s| s.present && s.enabled && !s.healthy) {
                let (key, level, action) = match s.name.as_str() {
                    "AHRS/EKF" => (
                        "ekf",
                        if airborne { 1 } else { 3 },
                        if airborne { Text::new("Estimator unhealthy: land as soon as safe, be ready for manual control.") } else { Text::new("Do not arm: estimator not healthy.") },
                    ),
                    "Pre-arm" => ("prearm", 3, Text::new("Pre-arm checks failing: read the PX4 messages before arming.")),
                    _ => ("sensor", if airborne { 2 } else { 3 }, Text::new("Sensor unhealthy: check it before flight; land if airborne.")),
                };
                out.push(Condition {
                    key: format!("{key}:{}:{id}", s.name),
                    level,
                    aircraft: Some(id),
                    title: Text::new("{name}: {sensor} unhealthy").var("name", n.as_str()).var("sensor", s.name.as_str()),
                    action,
                    raw: None,
                });
            }
        }

        // MAVLink signing (SE-03), when this station signs.
        if let Some(sg) = &a.signing {
            let counts = Some(format!("last 10 s: {} valid, {} failed, {} unsigned", sg.valid, sg.invalid, sg.unsigned));
            if sg.invalid > 0 && (sg.key_id.is_some() || sg.pending_key_id.is_some()) {
                out.push(cond(
                    "signing_mismatch",
                    if airborne { 1 } else { 2 },
                    Text::new("{name}: messages fail the signature check"),
                    if airborne {
                        Text::new("The aircraft may hold another key or someone replays its messages: it may ignore this station. PX4's failsafes act on their own; keep QGroundControl ready.")
                    } else {
                        Text::new("The aircraft may hold another key: it may ignore this station's commands. Do not take off; check its key on the Keys page.")
                    },
                    counts,
                ));
            } else if sg.key_id.is_some() && sg.valid == 0 && sg.unsigned > 0 {
                out.push(cond(
                    "signing_off",
                    3,
                    Text::new("{name} does not sign its messages"),
                    Text::new("Signing is not active on the aircraft (MAV_SIGN_CFG 0, or the key was not loaded): anyone on its radio channel can command it. Load the key and turn signing on."),
                    counts,
                ));
            } else if sg.key_id.is_none() && sg.pending_key_id.is_none() {
                out.push(cond(
                    "signing_no_key",
                    3,
                    Text::new("{name}: no signing key"),
                    Text::new("This station sends to it unsigned. An admin generates and loads a key on the Keys page."),
                    None,
                ));
            }
        }
    }

    pub fn acknowledge(&mut self, id: u32, by: &str) -> bool {
        match self.alerts.values_mut().find(|a| a.id == id) {
            Some(a) if !a.acknowledged => {
                a.acknowledged = true;
                a.acknowledged_by = Some(by.into());
                self.changed = true;
                true
            }
            Some(_) => true,
            None => false,
        }
    }

    pub fn get(&self, id: u32) -> Option<&Alert> {
        self.alerts.values().find(|a| a.id == id)
    }

    /// Alerts in display order: level first (critical on top), newest first within a level.
    pub fn alerts(&self) -> Vec<Alert> {
        let mut v: Vec<Alert> = self.alerts.values().cloned().collect();
        v.sort_by(|a, b| a.level.cmp(&b.level).then(b.last_utc_ms.cmp(&a.last_utc_ms)));
        v
    }

    pub fn log(&self) -> Vec<LogEntry> {
        self.log.iter().cloned().collect()
    }

    /// True once after anything changed (the server pushes the alert list then).
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
}

fn severity_name(s: u8) -> &'static str {
    ["EMERGENCY", "ALERT", "CRITICAL", "ERROR", "WARNING", "NOTICE", "INFO", "DEBUG"].get(s as usize).copied().unwrap_or("?")
}

/// Plain-language title and recommended action for common PX4 messages.
fn explain_statustext(text: &str) -> (Text, Text) {
    let t = text.to_lowercase();
    if t.contains("connection to ground station lost") || t.contains("gcs connection lost") {
        (Text::new("aircraft lost the ground station link"), Text::new("PX4 failsafe is acting. Restore the link; take control when it returns."))
    } else if t.contains("battery") && (t.contains("critical") || t.contains("emergency")) {
        (Text::new("battery failsafe"), Text::new("Let the aircraft land; do not override unless it is unsafe."))
    } else if t.contains("battery") {
        (Text::new("battery warning"), Text::new("Return home and land soon."))
    } else if t.contains("geofence") || t.contains("fence") {
        (Text::new("geofence"), Text::new("Turn back inside the boundary; the breach action may take over."))
    } else if t.contains("arming denied") || t.contains("preflight fail") || t.contains("prearm") {
        (Text::lit(text), Text::new("Resolve the reported check before arming again."))
    } else if t.contains("failsafe") {
        (Text::new("failsafe active"), Text::new("Monitor the aircraft; PX4 is executing its failsafe action."))
    } else if t.contains("ekf") || t.contains("estimator") {
        (Text::new("estimator problem"), Text::new("Land as soon as safe; be ready for manual control."))
    } else if t.contains("motor") || t.contains("esc") {
        (Text::new("propulsion problem"), Text::new("Land now if airborne."))
    } else {
        (Text::lit(text), Text::new("Read the full PX4 message and act on it."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skywin_proto::api::Freshness;

    fn aircraft(pct: f32) -> AircraftState {
        AircraftState {
            system_id: 1,
            name: "SW-01".into(),
            connected: true,
            heartbeat: Freshness { age_ms: Some(10), stale: false },
            battery: Freshness { age_ms: Some(10), stale: false },
            battery_pct: Some(pct),
            ..Default::default()
        }
    }

    #[test]
    fn signing_problems_raise_alerts() {
        use skywin_proto::api::{LandedState, SigningState};
        let with = |s: SigningState, airborne: bool| AircraftState {
            signing: Some(s),
            armed: Some(airborne),
            landed: Some(if airborne { LandedState::InAir } else { LandedState::OnGround }),
            ..aircraft(80.0)
        };
        let key = || Some("0011223344556677".to_string());
        let alerts = |a: AircraftState| {
            let mut e = AlertEngine::new(AlertConfig::default());
            e.evaluate(0, &[a], &[]);
            e.alerts().into_iter().map(|a| (a.key, a.level)).collect::<Vec<_>>()
        };
        // All well: signed frames with the active key.
        assert!(alerts(with(SigningState { key_id: key(), valid: 40, ..Default::default() }, true)).is_empty());
        // Frames that fail: warning on the ground, critical in the air.
        assert_eq!(alerts(with(SigningState { key_id: key(), valid: 30, invalid: 2, ..Default::default() }, false)), [("signing_mismatch:1".into(), 2)]);
        assert_eq!(alerts(with(SigningState { key_id: key(), invalid: 5, ..Default::default() }, true)), [("signing_mismatch:1".into(), 1)]);
        // The aircraft does not sign although this station holds its key.
        assert_eq!(alerts(with(SigningState { key_id: key(), unsigned: 40, ..Default::default() }, false)), [("signing_off:1".into(), 3)]);
        // No key at all.
        assert_eq!(alerts(with(SigningState { unsigned: 40, ..Default::default() }, false)), [("signing_no_key:1".into(), 3)]);
        // A key waiting to be loaded while the aircraft still sends unsigned: nothing to fix yet.
        assert!(alerts(with(SigningState { pending_key_id: key(), unsigned: 40, ..Default::default() }, false)).is_empty());
        // A station without signing raises nothing.
        assert!(alerts(aircraft(80.0)).is_empty());
    }

    #[test]
    fn battery_levels_and_display_order() {
        let mut e = AlertEngine::new(AlertConfig::default());
        e.evaluate(1000, &[aircraft(25.0)], &[]);
        let a = e.alerts();
        assert_eq!((a.len(), a[0].level), (1, 2));
        e.evaluate(2000, &[aircraft(10.0)], &[]);
        let a = e.alerts();
        assert_eq!(a[0].level, 1, "critical on top");
        assert!(a[0].title.contains("critical"));
    }

    #[test]
    fn critical_stays_until_acknowledged_and_cleared() {
        let mut e = AlertEngine::new(AlertConfig::default());
        e.evaluate(0, &[aircraft(10.0)], &[]);
        let id = e.alerts()[0].id;
        e.evaluate(100, &[aircraft(60.0)], &[]); // cleared, not acked
        assert_eq!(e.alerts().len(), 1);
        assert!(!e.alerts()[0].active);
        assert!(e.acknowledge(id, "pilot1"));
        e.evaluate(200, &[aircraft(60.0)], &[]);
        assert!(e.alerts().is_empty());
    }

    #[test]
    fn acknowledged_but_active_stays_visible() {
        let mut e = AlertEngine::new(AlertConfig::default());
        e.evaluate(0, &[aircraft(10.0)], &[]);
        let id = e.alerts()[0].id;
        e.acknowledge(id, "pilot1");
        e.evaluate(100, &[aircraft(10.0)], &[]);
        let a = &e.alerts()[0];
        assert!(a.acknowledged && a.active && a.count == 1, "no re-raise while it holds");
    }

    #[test]
    fn returning_condition_re_raises() {
        let mut e = AlertEngine::new(AlertConfig::default());
        e.evaluate(0, &[aircraft(25.0)], &[]);
        let id = e.alerts()[0].id;
        e.acknowledge(id, "p");
        e.evaluate(10, &[aircraft(40.0)], &[]);
        assert!(e.alerts().is_empty());
        e.evaluate(20, &[aircraft(25.0)], &[]);
        assert_eq!(e.alerts().len(), 1);
        assert!(!e.alerts()[0].acknowledged);
    }

    #[test]
    fn duplicate_statustext_merges_with_count() {
        let mut e = AlertEngine::new(AlertConfig::default());
        let ev = VehicleEvent::StatusText { system_id: 1, severity: 2, text: "Failsafe: RC lost".into() };
        e.on_event(0, &ev, "SW-01");
        e.on_event(5, &ev, "SW-01");
        let a = e.alerts();
        assert_eq!(a.len(), 1);
        assert_eq!((a[0].count, a[0].level), (2, 1));
        assert!(a[0].raw.as_deref().unwrap().contains("CRITICAL"));
        // Event alerts are inactive at once, so ack removes them on the next evaluation.
        e.acknowledge(a[0].id, "p");
        e.evaluate(10, &[], &[]);
        assert!(e.alerts().is_empty());
    }

    #[test]
    fn info_goes_to_log_only() {
        let mut e = AlertEngine::new(AlertConfig::default());
        e.on_event(0, &VehicleEvent::StatusText { system_id: 1, severity: 6, text: "Takeoff detected".into() }, "SW-01");
        e.on_event(0, &VehicleEvent::ModeChanged { system_id: 1, from: None, to: FlightMode::Hold }, "SW-01");
        assert!(e.alerts().is_empty());
        assert_eq!(e.log().len(), 2);
    }

    #[test]
    fn lost_aircraft_suppresses_stale_value_alerts() {
        let mut e = AlertEngine::new(AlertConfig::default());
        let mut a = aircraft(5.0);
        a.connected = false;
        e.evaluate(0, &[a], &[]);
        let alerts = e.alerts();
        assert_eq!(alerts.len(), 1);
        assert!(alerts[0].key.starts_with("aircraft_lost"));
    }

    #[test]
    fn caution_lingers_then_goes() {
        let mut e = AlertEngine::new(AlertConfig::default());
        e.on_event(0, &VehicleEvent::StatusText { system_id: 1, severity: 5, text: "Mission paused".into() }, "SW-01");
        e.evaluate(1000, &[], &[]);
        assert_eq!(e.alerts().len(), 1);
        e.evaluate(31_000, &[], &[]);
        assert!(e.alerts().is_empty());
    }
}
