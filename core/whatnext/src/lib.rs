//! What happens next (UI-02): "what will the aircraft do if X happens now?", answered only
//! from PX4's own failsafe parameters, its current state and the mission. Parameters are read
//! through a versioned mapping; anything missing or outside the mapping is reported as
//! unknown, never guessed (plan section 17).

use serde::Deserialize;
use skywin_proto::api::{AircraftState, FailsafeEvent, LandedState, WhatNext};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
pub struct ParamDef {
    pub name: String,
    #[serde(default)]
    pub values: BTreeMap<i64, String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Mapping {
    pub id: String,
    pub version_min: String,
    pub version_max: String,
    pub params: BTreeMap<String, ParamDef>,
}

/// Semantic keys the engine uses; every mapping must define them.
pub const KEYS: &[&str] = &[
    "link_loss_action",
    "link_loss_timeout_s",
    "rc_loss_action",
    "low_battery_action",
    "battery_low_fraction",
    "battery_critical_fraction",
    "return_alt_m",
    "return_min_dist_m",
    "cruise_speed_ms",
    "geofence_action",
    "geofence_max_hor_m",
    "geofence_max_ver_m",
];

pub const ACTIONS: &[&str] = &["none", "warning", "hold", "return", "land", "terminate", "disarm", "return_then_land"];

fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let mut it = v.split('.').map(|p| p.parse::<u32>().ok());
    Some((it.next()??, it.next()??, it.next().flatten().unwrap_or(0)))
}

impl Mapping {
    pub fn parse(text: &str) -> Result<Self, String> {
        let m: Self = serde_yaml::from_str(text).map_err(|e| e.to_string())?;
        for k in KEYS {
            if !m.params.contains_key(*k) {
                return Err(format!("mapping {} has no '{k}'", m.id));
            }
        }
        for (k, p) in &m.params {
            if let Some(bad) = p.values.values().find(|a| !ACTIONS.contains(&a.as_str())) {
                return Err(format!("mapping {}: {k} has unknown action '{bad}'", m.id));
            }
        }
        parse_version(&m.version_min).ok_or("bad version_min")?;
        parse_version(&m.version_max).ok_or("bad version_max")?;
        Ok(m)
    }

    pub fn applies(&self, version: &str) -> bool {
        match (parse_version(version), parse_version(&self.version_min), parse_version(&self.version_max)) {
            (Some(v), Some(lo), Some(hi)) => lo <= v && v <= hi,
            _ => false,
        }
    }

    /// The PX4 parameter names to read from the aircraft.
    pub fn param_names(&self) -> Vec<String> {
        self.params.values().map(|p| p.name.clone()).collect()
    }
}

pub fn load_mappings(dir: &Path) -> Result<Vec<Mapping>, String> {
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("cannot read {}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "yaml"))
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|p| Mapping::parse(&std::fs::read_to_string(p).map_err(|e| e.to_string())?).map_err(|e| format!("{}: {e}", p.display())))
        .collect()
}

/// Planning speeds used when the aircraft does not report its own (labelled "about").
const CLIMB_DEFAULT: f64 = 2.5;
const DESCENT_DEFAULT: f64 = 0.7;

struct View<'a> {
    m: &'a Mapping,
    p: &'a HashMap<String, f64>,
}

impl View<'_> {
    fn num(&self, key: &str) -> Option<f64> {
        self.p.get(&self.m.params.get(key)?.name).copied()
    }
    fn action(&self, key: &str) -> Option<&str> {
        let def = self.m.params.get(key)?;
        let v = self.p.get(&def.name)?;
        def.values.get(&(v.round() as i64)).map(String::as_str)
    }
    fn src(&self, keys: &[&str]) -> String {
        keys.iter()
            .filter_map(|k| {
                let def = self.m.params.get(*k)?;
                let v = self.p.get(&def.name).map_or("?".into(), |v| if v.fract() == 0.0 { format!("{v:.0}") } else { format!("{v}") });
                Some(format!("{}={v}", def.name))
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn unknown(event: FailsafeEvent, why: &str) -> WhatNext {
    WhatNext { event, text: format!("Unknown: {why}"), source: String::new(), known: false, caution: true }
}

fn minutes(s: f64) -> String {
    if s < 90.0 { format!("{:.0} s", s.max(1.0)) } else { format!("{:.0} min", s / 60.0) }
}

fn airborne(a: &AircraftState) -> bool {
    a.armed == Some(true) && !matches!(a.landed, Some(LandedState::OnGround))
}

/// Within RTL_MIN_DIST of home PX4 does not climb or cruise: it descends and lands at home.
fn near_home(v: &View, a: &AircraftState) -> Option<bool> {
    Some((a.distance_home_m? as f64) < v.num("return_min_dist_m")?)
}

/// Seconds to fly home at the return altitude and land, from PX4's own speeds when reported.
fn return_time(v: &View, a: &AircraftState) -> Option<f64> {
    let dist = a.distance_home_m? as f64;
    let alt = a.alt_rel_m? as f64;
    let descent = v.num("descent_speed_ms").filter(|c| *c > 0.1).unwrap_or(DESCENT_DEFAULT);
    if near_home(v, a)? {
        return Some(alt / descent);
    }
    let rtl = v.num("return_alt_m")?;
    let cruise = v.num("cruise_speed_ms").filter(|c| *c > 0.5)?;
    let climb = v.num("climb_speed_ms").filter(|c| *c > 0.1).unwrap_or(CLIMB_DEFAULT);
    let cruise_alt = alt.max(rtl);
    Some((cruise_alt - alt) / climb + dist / cruise + cruise_alt / descent)
}

fn action_phrase(action: &str, v: &View, a: &AircraftState) -> (String, bool) {
    match action {
        "none" => ("PX4 takes no action".into(), true),
        "warning" => ("PX4 only warns; the aircraft carries on".into(), true),
        "hold" => (format!("hold position{}", a.alt_rel_m.map_or(String::new(), |h| format!(" at {h:.0} m"))), false),
        "return" | "return_then_land" => {
            let t = return_time(v, a).map_or(String::new(), |t| format!(", about {}", minutes(t)));
            if near_home(v, a) == Some(true) {
                return (format!("descend and land at home{t}"), false);
            }
            let rtl = v.num("return_alt_m");
            let alt = match (a.alt_rel_m, rtl) {
                (Some(h), Some(r)) => format!(" at {:.0} m", (h as f64).max(r)),
                _ => String::new(),
            };
            (format!("return home{alt} by the direct route and land{t}"), false)
        }
        "land" => {
            let t = a.alt_rel_m.map_or(String::new(), |h| format!(", about {}", minutes(h as f64 / v.num("descent_speed_ms").unwrap_or(DESCENT_DEFAULT))));
            (format!("land where it is{t}"), false)
        }
        "terminate" => ("flight termination: outputs cut, the aircraft falls".into(), true),
        "disarm" => ("disarm: motors stop, the aircraft falls".into(), true),
        _ => ("an action this station does not know".into(), true),
    }
}

fn link_loss(v: &View, a: &AircraftState) -> WhatNext {
    let e = FailsafeEvent::LinkLoss;
    let source = v.src(&["link_loss_action", "link_loss_timeout_s", "return_alt_m"]);
    let Some(action) = v.action("link_loss_action") else { return unknown(e, "link-loss action not read from the aircraft") };
    let wait = v.num("link_loss_timeout_s").map_or(String::new(), |t| format!("after {t:.0} s, "));
    let (what, caution) = action_phrase(action, v, a);
    let text = if airborne(a) {
        format!("Link lost now: {wait}{what}.")
    } else {
        format!("In flight, link loss would make PX4 {wait}{what}.")
    };
    WhatNext { event: e, text, source, known: true, caution }
}

fn rc_loss(v: &View, a: &AircraftState) -> WhatNext {
    let e = FailsafeEvent::RcLoss;
    let source = v.src(&["rc_loss_action"]);
    let Some(action) = v.action("rc_loss_action") else { return unknown(e, "RC-loss action not read from the aircraft") };
    let (what, caution) = action_phrase(action, v, a);
    WhatNext { event: e, text: format!("RC lost: {what}."), source, known: true, caution }
}

fn low_battery(v: &View, a: &AircraftState) -> WhatNext {
    let e = FailsafeEvent::LowBattery;
    let source = v.src(&["low_battery_action", "battery_low_fraction", "battery_critical_fraction"]);
    let Some(action) = v.action("low_battery_action") else { return unknown(e, "low-battery action not read from the aircraft") };
    let (Some(low), Some(crit)) = (v.num("battery_low_fraction"), v.num("battery_critical_fraction")) else {
        return unknown(e, "battery thresholds not read from the aircraft");
    };
    let (low, crit) = (low * 100.0, crit * 100.0);
    let pct = a.battery_pct.filter(|_| !a.battery.stale).map(|p| p as f64);
    let rate = a.battery_rate_pct_min.map(|r| r as f64).filter(|r| *r > 0.01);
    let trigger = match action {
        "warning" => {
            return WhatNext {
                event: e,
                text: format!("Low battery: PX4 only warns at {low:.0}% and {crit:.0}%; it will not return or land by itself."),
                source,
                known: true,
                caution: true,
            }
        }
        "land" => format!("At {crit:.0}% PX4 lands where it is"),
        _ => format!("Return triggers at {crit:.0}%"),
    };
    let text = match (pct, rate, airborne(a)) {
        (Some(p), Some(r), true) if p > crit => {
            let mins = (p - crit) / r;
            let reserve = if action == "land" {
                String::new()
            } else {
                return_time(v, a).map_or(String::new(), |t| format!("; landing reserve at home about {:.0}%", (crit - r * t / 60.0).max(0.0)))
            };
            format!("{trigger} in about {mins:.0} min{reserve}.")
        }
        (Some(p), _, _) if p <= crit => format!("{trigger}: the battery is already at {p:.0}%."),
        (_, None, true) => format!("{trigger}; time to that level is known after a minute of flight."),
        _ => format!("{trigger} (warning at {low:.0}%)."),
    };
    WhatNext { event: e, text, source, known: true, caution: pct.is_some_and(|p| p <= low) }
}

fn geofence(v: &View, a: &AircraftState) -> WhatNext {
    let e = FailsafeEvent::Geofence;
    let source = v.src(&["geofence_action", "geofence_max_hor_m", "geofence_max_ver_m"]);
    let Some(action) = v.action("geofence_action") else { return unknown(e, "geofence action not read from the aircraft") };
    let (Some(hor), Some(ver)) = (v.num("geofence_max_hor_m"), v.num("geofence_max_ver_m")) else {
        return unknown(e, "geofence limits not read from the aircraft");
    };
    if action == "none" || (hor <= 0.0 && ver <= 0.0) {
        return WhatNext { event: e, text: "No geofence is active on the aircraft.".into(), source, known: true, caution: true };
    }
    let (what, action_caution) = action_phrase(action, v, a);
    let mut parts = Vec::new();
    let mut close = false;
    if let (true, Some(d)) = (hor > 0.0, a.distance_home_m) {
        let left = hor - d as f64;
        close |= left < 100.0;
        parts.push(if left > 0.0 { format!("{left:.0} m to the boundary") } else { format!("outside the {hor:.0} m boundary") });
    }
    if let (true, Some(h)) = (ver > 0.0, a.alt_rel_m) {
        let left = ver - h as f64;
        close |= left < 20.0;
        parts.push(format!("{:.0} m below the ceiling", left.max(0.0)));
    }
    let where_ = if parts.is_empty() { "position unknown".to_string() } else { parts.join(", ") };
    WhatNext { event: e, text: format!("Geofence: {where_}. On breach PX4 will {what}."), source, known: true, caution: close || action_caution }
}

/// Time on station (MD-03), in seconds: how long the aircraft can stay before it must start
/// home to land with the battery at PX4's low-battery warning level (BAT_LOW_THR). It uses
/// the battery use measured in flight and the return time from PX4's own speeds, so it is
/// `None` until both are known. 0 means start home now.
pub fn time_on_station_s(mappings: &[Mapping], version: Option<&str>, params: &HashMap<String, f64>, a: &AircraftState) -> Option<f32> {
    let version = version?;
    let m = mappings.iter().find(|m| m.applies(version))?;
    let v = View { m, p: params };
    if !airborne(a) {
        return None;
    }
    let pct = a.battery_pct.filter(|_| !a.battery.stale)? as f64;
    let rate = a.battery_rate_pct_min.map(|r| r as f64).filter(|r| *r > 0.01)?;
    let low = v.num("battery_low_fraction")? * 100.0;
    let home = return_time(&v, a)?;
    Some(((pct - low) / rate * 60.0 - home).max(0.0) as f32)
}

/// Outcomes for one aircraft. `version` is the reported PX4 version, if any.
pub fn evaluate(mappings: &[Mapping], version: Option<&str>, params: &HashMap<String, f64>, a: &AircraftState) -> Vec<WhatNext> {
    let all = [FailsafeEvent::LinkLoss, FailsafeEvent::LowBattery, FailsafeEvent::Geofence, FailsafeEvent::RcLoss];
    let Some(version) = version else {
        return all.iter().map(|e| unknown(*e, "the aircraft has not reported its PX4 version yet")).collect();
    };
    let Some(m) = mappings.iter().find(|m| m.applies(version)) else {
        return all.iter().map(|e| unknown(*e, &format!("PX4 {version} is not in this station's parameter map"))).collect();
    };
    let v = View { m, p: params };
    vec![link_loss(&v, a), low_battery(&v, a), geofence(&v, a), rc_loss(&v, a)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use skywin_proto::api::Freshness;

    const MAP: &str = include_str!("../../../config/px4-params/px4-v1.yaml");

    fn params(over: &[(&str, f64)]) -> HashMap<String, f64> {
        let mut p: HashMap<String, f64> = [
            ("NAV_DLL_ACT", 2.0),
            ("COM_DL_LOSS_T", 10.0),
            ("NAV_RCL_ACT", 1.0),
            ("COM_LOW_BAT_ACT", 3.0),
            ("BAT_LOW_THR", 0.20),
            ("BAT_CRIT_THR", 0.12),
            ("RTL_RETURN_ALT", 60.0),
            ("RTL_MIN_DIST", 10.0),
            ("MPC_XY_CRUISE", 10.0),
            ("MPC_Z_VEL_MAX_UP", 2.5),
            ("MPC_LAND_SPEED", 1.0),
            ("GF_ACTION", 3.0),
            ("GF_MAX_HOR_DIST", 1000.0),
            ("GF_MAX_VER_DIST", 120.0),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        for (k, v) in over {
            p.insert(k.to_string(), *v);
        }
        p
    }

    fn flying(dist: f32, alt: f32, pct: f32, rate: Option<f32>) -> AircraftState {
        let fresh = Freshness { age_ms: Some(10), stale: false };
        AircraftState {
            armed: Some(true),
            landed: Some(LandedState::InAir),
            distance_home_m: Some(dist),
            alt_rel_m: Some(alt),
            battery_pct: Some(pct),
            battery: fresh,
            battery_rate_pct_min: rate,
            ..Default::default()
        }
    }

    fn m() -> Vec<Mapping> {
        vec![Mapping::parse(MAP).unwrap()]
    }

    #[test]
    fn time_on_station_leaves_the_return_and_the_warning_level() {
        let t = |a: &AircraftState| time_on_station_s(&m(), Some("1.14.3"), &params(&[]), a);
        // 80% down to the 20% warning level at 2%/min is 30 min; the return takes 192 s.
        assert_eq!(t(&flying(1200.0, 30.0, 80.0, Some(2.0))), Some(1800.0 - 192.0));
        // Already too low to stay: start home now.
        assert_eq!(t(&flying(1200.0, 30.0, 22.0, Some(2.0))), Some(0.0));
        // Unknown until the battery use is measured, and not shown on the ground.
        assert_eq!(t(&flying(1200.0, 30.0, 80.0, None)), None);
        let mut ground = flying(0.0, 0.0, 80.0, Some(2.0));
        ground.landed = Some(LandedState::OnGround);
        assert_eq!(t(&ground), None);
        // A stale battery reading or an unknown PX4 version gives no figure.
        let mut stale = flying(1200.0, 30.0, 80.0, Some(2.0));
        stale.battery.stale = true;
        assert_eq!(t(&stale), None);
        assert_eq!(time_on_station_s(&m(), Some("0.9"), &params(&[]), &flying(1200.0, 30.0, 80.0, Some(2.0))), None);
    }

    #[test]
    fn link_loss_return_matches_the_plan_example() {
        let out = evaluate(&m(), Some("1.14.3"), &params(&[]), &flying(1200.0, 30.0, 80.0, Some(2.0)));
        let l = &out[0];
        assert!(l.known);
        // climb 30 m at 2.5 m/s (12 s) + 1200 m at 10 m/s (120 s) + descend 60 m at 1 m/s (60 s) = 192 s.
        assert_eq!(l.text, "Link lost now: after 10 s, return home at 60 m by the direct route and land, about 3 min.");
        assert!(l.source.contains("NAV_DLL_ACT=2"));
    }

    #[test]
    fn near_home_rtl_lands_without_climbing() {
        let out = evaluate(&m(), Some("1.14.3"), &params(&[]), &flying(4.0, 15.0, 80.0, None));
        // 15 m at 1 m/s.
        assert_eq!(out[0].text, "Link lost now: after 10 s, descend and land at home, about 15 s.");
    }

    #[test]
    fn low_battery_time_and_reserve() {
        let out = evaluate(&m(), Some("1.14.3"), &params(&[]), &flying(1200.0, 30.0, 30.0, Some(2.0)));
        // (30-12)/2 = 9 min; reserve 12 - 2*192/60 = 5.6%.
        assert_eq!(out[1].text, "Return triggers at 12% in about 9 min; landing reserve at home about 6%.");
        let no_rate = evaluate(&m(), Some("1.14.3"), &params(&[]), &flying(100.0, 30.0, 80.0, None));
        assert!(no_rate[1].text.contains("after a minute of flight"));
        let warn_only = evaluate(&m(), Some("1.14.3"), &params(&[("COM_LOW_BAT_ACT", 0.0)]), &flying(100.0, 30.0, 80.0, None));
        assert!(warn_only[1].caution && warn_only[1].text.contains("only warns"));
    }

    #[test]
    fn geofence_distance_and_disabled() {
        let out = evaluate(&m(), Some("1.14.3"), &params(&[]), &flying(950.0, 30.0, 80.0, None));
        assert!(out[2].text.starts_with("Geofence: 50 m to the boundary, 90 m below the ceiling."), "{}", out[2].text);
        assert!(out[2].caution, "close to the boundary");
        let off = evaluate(&m(), Some("1.14.3"), &params(&[("GF_ACTION", 0.0)]), &flying(950.0, 30.0, 80.0, None));
        assert_eq!(off[2].text, "No geofence is active on the aircraft.");
    }

    #[test]
    fn dangerous_or_disabled_actions_are_flagged() {
        let out = evaluate(&m(), Some("1.14.3"), &params(&[("NAV_DLL_ACT", 0.0), ("NAV_RCL_ACT", 5.0)]), &flying(100.0, 30.0, 80.0, None));
        assert!(out[0].caution && out[0].text.contains("no action"));
        assert!(out[3].caution && out[3].text.contains("termination"));
    }

    #[test]
    fn unknown_never_guesses() {
        let a = flying(100.0, 30.0, 80.0, None);
        assert!(evaluate(&m(), None, &params(&[]), &a).iter().all(|w| !w.known));
        let other = evaluate(&m(), Some("1.16.0"), &params(&[]), &a);
        assert!(other.iter().all(|w| !w.known && w.text.contains("1.16.0")));
        // A parameter not read yet.
        let mut p = params(&[]);
        p.remove("NAV_DLL_ACT");
        assert!(!evaluate(&m(), Some("1.14.3"), &p, &a)[0].known);
        // A value the mapping does not define.
        assert!(!evaluate(&m(), Some("1.14.3"), &params(&[("NAV_DLL_ACT", 4.0)]), &a)[0].known);
    }

    #[test]
    fn on_the_ground_it_is_phrased_as_a_forecast() {
        let mut a = flying(0.0, 0.0, 99.0, None);
        a.armed = Some(false);
        a.landed = Some(LandedState::OnGround);
        let out = evaluate(&m(), Some("1.14.3"), &params(&[]), &a);
        assert!(out[0].text.starts_with("In flight, link loss would make PX4"), "{}", out[0].text);
    }

    #[test]
    fn mapping_validation() {
        assert!(Mapping::parse(&MAP.replace("2: return,", "2: fly_away,")).is_err());
        assert!(Mapping::parse(&MAP.replace("  geofence_max_ver_m: {name: GF_MAX_VER_DIST}\n", "")).is_err());
        let m = Mapping::parse(MAP).unwrap();
        assert!(m.applies("1.13.0") && m.applies("1.15.2") && !m.applies("1.12.9") && !m.applies("2.0.0"));
    }
}
