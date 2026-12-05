//! Mission validation. Each check passes, fails, or is *unknown* when the data or model it
//! needs is missing; unknown is shown to the operator and never treated as a pass.
//!
//! The ground under the route comes from the offline maps installed on the station (NF-05):
//! whether each point lies inside an installed map area, and the terrain height from the
//! area's elevation model. Without them both checks stay unknown.

use serde::Deserialize;
use skywin_proto::api::{CheckStatus, Home, ItemKind, MissionPlan, Text, ValidationCheck, ValidationReport};

#[derive(Debug, Clone, Deserialize)]
pub struct Limits {
    pub min_alt_m: f32,
    pub max_alt_m: f32,
    /// No waypoint further than this from home.
    pub max_range_m: f64,
    /// Battery that must remain at landing.
    pub battery_reserve_pct: f32,
    /// Planning consumption at cruise (per aircraft type; calibrate from FlightLens later).
    pub consumption_pct_per_min: f32,
    pub max_items: usize,
    /// Lowest height above the ground anywhere along the route, from the installed elevation.
    #[serde(default = "default_clearance")]
    pub min_terrain_clearance_m: f32,
    /// Refuse a route that leaves the installed offline maps (otherwise it is a warning).
    #[serde(default)]
    pub require_map_coverage: bool,
}

fn default_clearance() -> f32 {
    20.0
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            min_alt_m: 15.0,
            max_alt_m: 120.0,
            max_range_m: 2000.0,
            battery_reserve_pct: 25.0,
            consumption_pct_per_min: 2.5,
            max_items: 300,
            min_terrain_clearance_m: default_clearance(),
            require_map_coverage: false,
        }
    }
}

/// What the station knows about the ground: its installed offline maps.
pub trait Ground {
    /// Installed map areas, as names with versions; empty when none is installed.
    fn map_areas(&self) -> Vec<String>;
    /// The installed area covering a point, as name and version.
    fn map_at(&self, lat: f64, lon: f64) -> Option<String>;
    /// Ground height above mean sea level from the installed elevation, metres.
    fn elevation_m(&self, lat: f64, lon: f64) -> Option<f64>;
    /// One standard deviation of the elevation model's error, metres.
    fn elevation_sigma_m(&self) -> f64;
}

/// No maps installed.
pub struct NoGround;

impl Ground for NoGround {
    fn map_areas(&self) -> Vec<String> {
        vec![]
    }
    fn map_at(&self, _: f64, _: f64) -> Option<String> {
        None
    }
    fn elevation_m(&self, _: f64, _: f64) -> Option<f64> {
        None
    }
    fn elevation_sigma_m(&self) -> f64 {
        0.0
    }
}

/// Points along the route this far apart at most.
const SAMPLE_M: f64 = 25.0;

fn check(name: Text, status: CheckStatus, detail: Text) -> ValidationCheck {
    ValidationCheck { name: name.render(), status, detail: detail.render(), name_tr: name, detail_tr: detail }
}

fn metres(v: impl Into<f64>) -> Text {
    Text::lit(format!("{:.0} m", v.into()))
}

/// Points along the whole flown path, each with its height above home: from the take-off
/// point (at its altitude, not the climb itself) through every waypoint, then the return home
/// (or to a landing point) at the last altitude flown, and points in between at most
/// [`SAMPLE_M`] apart. PX4's return never flies lower than the altitude it starts from, so the
/// last altitude is a lower bound for that leg. The final descent is not sampled.
fn route_samples(plan: &MissionPlan) -> Vec<(f64, f64, f64)> {
    let mut out: Vec<(f64, f64, f64)> = Vec::new();
    let mut home: Option<(f64, f64)> = None;
    let leg_to = |out: &mut Vec<(f64, f64, f64)>, to: (f64, f64, f64)| {
        if let Some(&(la, lo, alt)) = out.last() {
            let d = crate::generate::dist_m([la, lo], [to.0, to.1]);
            let n = (d / SAMPLE_M).ceil().max(1.0) as usize;
            for k in 1..n {
                let f = k as f64 / n as f64;
                out.push((la + (to.0 - la) * f, lo + (to.1 - lo) * f, alt + (to.2 - alt) * f));
            }
        }
        out.push(to);
    };
    for it in &plan.items {
        let here = (it.lat, it.lon, f64::from(it.alt_rel_m));
        match it.kind {
            ItemKind::Takeoff => {
                home.get_or_insert((it.lat, it.lon));
                leg_to(&mut out, here);
            }
            ItemKind::Waypoint => leg_to(&mut out, here),
            ItemKind::Land | ItemKind::ReturnToLaunch => {
                let to = if it.kind == ItemKind::Land { Some((it.lat, it.lon)) } else { home };
                if let (Some((la, lo)), Some(&(_, _, alt))) = (to, out.last()) {
                    leg_to(&mut out, (la, lo, alt));
                }
            }
            _ => {}
        }
    }
    out
}

fn map_check(samples: &[(f64, f64, f64)], ground: &dyn Ground, limits: &Limits) -> ValidationCheck {
    use CheckStatus::*;
    let name = Text::new("Offline map");
    let areas = ground.map_areas();
    if areas.is_empty() {
        return if limits.require_map_coverage {
            check(name, Fail, Text::new("no offline map is installed, and this station requires one to plan"))
        } else {
            check(name, Unknown, Text::new("no offline map is installed: the map shows no ground features"))
        };
    }
    let mut used: Vec<String> = Vec::new();
    let mut outside = 0;
    for (lat, lon, _) in samples {
        match ground.map_at(*lat, *lon) {
            Some(a) if !used.contains(&a) => used.push(a),
            Some(_) => {}
            None => outside += 1,
        }
    }
    if samples.is_empty() {
        return check(name, Unknown, Text::new("the route has no waypoints to check"));
    }
    if outside == 0 {
        return check(name, Pass, Text::new("the whole route is inside {areas}").var("areas", used.join(", ")));
    }
    let pct = (100.0 * outside as f64 / samples.len() as f64).ceil();
    let detail = Text::new("{pct} of the route is outside the installed maps ({areas})").var("pct", format!("{pct:.0}%")).var("areas", areas.join(", "));
    check(name, if limits.require_map_coverage { Fail } else { Unknown }, detail)
}

fn terrain_check(samples: &[(f64, f64, f64)], home: Option<&Home>, ground: &dyn Ground, limits: &Limits) -> ValidationCheck {
    use CheckStatus::*;
    let name = Text::new("Terrain clearance");
    let Some(home) = home else {
        return check(name, Unknown, Text::new("home position not known yet"));
    };
    let heights: Vec<Option<f64>> = samples.iter().map(|(la, lo, _)| ground.elevation_m(*la, *lo)).collect();
    let missing = heights.iter().filter(|h| h.is_none()).count();
    if samples.is_empty() || missing == samples.len() {
        return check(name, Unknown, Text::new("no elevation model installed for this area; altitudes are above home, not above ground"));
    }
    if missing > 0 {
        return check(
            name,
            Unknown,
            Text::new("no elevation for {pct} of the route; altitudes there are above home, not above ground")
                .var("pct", format!("{:.0}%", (100.0 * missing as f64 / samples.len() as f64).ceil())),
        );
    }
    // Height above the ground at each point, and how far along the route the lowest one is.
    let (mut lowest, mut at) = (f64::MAX, 0usize);
    for (i, ((_, _, rel), g)) in samples.iter().zip(&heights).enumerate() {
        let agl = f64::from(home.alt_amsl_m) + rel - g.expect("checked");
        if agl < lowest {
            (lowest, at) = (agl, i);
        }
    }
    let along: f64 = samples.windows(2).take(at).map(|w| crate::generate::dist_m([w[0].0, w[0].1], [w[1].0, w[1].1])).sum();
    let detail = |t: Text| {
        t.var("agl", metres(lowest))
            .var("along", metres(along))
            .var("limit", metres(limits.min_terrain_clearance_m))
            .var("sigma", metres(ground.elevation_sigma_m()))
    };
    if lowest >= f64::from(limits.min_terrain_clearance_m) {
        check(name, Pass, detail(Text::new("lowest {agl} above the ground, {along} along the route; limit {limit}, elevation model ±{sigma}")))
    } else {
        check(name, Fail, detail(Text::new("only {agl} above the ground {along} along the route, under the {limit} limit (elevation model ±{sigma})")))
    }
}

pub fn validate(plan: &MissionPlan, home: Option<&Home>, battery_pct: Option<f32>, limits: &Limits, ground: &dyn Ground) -> ValidationReport {
    use CheckStatus::*;
    let mut checks = Vec::new();
    let flown: Vec<_> = plan.items.iter().filter(|i| matches!(i.kind, ItemKind::Waypoint | ItemKind::Takeoff)).collect();

    let (lo, hi) = flown.iter().fold((f32::MAX, f32::MIN), |(a, b), i| (a.min(i.alt_rel_m), b.max(i.alt_rel_m)));
    let alt = |t: Text| t.var("lo", metres(lo)).var("hi", metres(hi)).var("min", metres(limits.min_alt_m)).var("max", metres(limits.max_alt_m));
    checks.push(if lo >= limits.min_alt_m && hi <= limits.max_alt_m {
        check(Text::new("Altitude"), Pass, alt(Text::new("{lo} to {hi} above home, limits {min} to {max}")))
    } else {
        check(Text::new("Altitude"), Fail, alt(Text::new("{lo} to {hi} is outside {min} to {max}")))
    });

    let range = Text::new("Range from home");
    checks.push(match home {
        Some(h) => {
            let far = flown.iter().map(|i| crate::generate::dist_m([h.lat, h.lon], [i.lat, i.lon])).fold(0.0, f64::max);
            let t = |t: Text| t.var("far", metres(far)).var("limit", metres(limits.max_range_m));
            if far <= limits.max_range_m {
                check(range, Pass, t(Text::new("furthest point {far}, limit {limit}")))
            } else {
                check(range, Fail, t(Text::new("furthest point {far} is beyond {limit}")))
            }
        }
        None => check(range, Unknown, Text::new("home position not known yet")),
    });

    let minutes = plan.duration_s / 60.0;
    let need = minutes * limits.consumption_pct_per_min;
    let margin = Text::new("Battery margin");
    checks.push(match battery_pct {
        Some(b) => {
            let left = b - need;
            let detail = Text::new("about {min} min, uses about {need} of {have}: lands with about {left} (reserve {reserve})")
                .var("min", format!("{minutes:.0}"))
                .var("need", format!("{need:.0}%"))
                .var("have", format!("{b:.0}%"))
                .var("left", format!("{left:.0}%"))
                .var("reserve", format!("{:.0}%", limits.battery_reserve_pct));
            check(margin, if left >= limits.battery_reserve_pct { Pass } else { Fail }, detail)
        }
        None => check(margin, Unknown, Text::new("about {min} min; battery level not known").var("min", format!("{minutes:.0}"))),
    });

    let size = Text::new("Mission size");
    checks.push(if plan.items.len() <= limits.max_items {
        check(size, Pass, Text::new("{n} items").var("n", plan.items.len().to_string()))
    } else {
        check(size, Fail, Text::new("{n} items, limit {max}").var("n", plan.items.len().to_string()).var("max", limits.max_items.to_string()))
    });

    let samples = route_samples(plan);
    checks.push(map_check(&samples, ground, limits));
    checks.push(terrain_check(&samples, home, ground, limits));

    ValidationReport { ok: checks.iter().all(|c| c.status != Fail), checks }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skywin_proto::api::{MissionItem, MissionType};

    /// A map covering lon < 38.76, ground at 2355 m with a 100 m wall east of lon 38.755.
    struct TestGround {
        with_map: bool,
        with_elevation: bool,
    }

    impl Ground for TestGround {
        fn map_areas(&self) -> Vec<String> {
            if self.with_map { vec!["Test area 1.0.0".into()] } else { vec![] }
        }
        fn map_at(&self, _: f64, lon: f64) -> Option<String> {
            (self.with_map && lon < 38.76).then(|| "Test area 1.0.0".into())
        }
        fn elevation_m(&self, _: f64, lon: f64) -> Option<f64> {
            self.with_elevation.then_some(if lon > 38.755 { 2455.0 } else { 2355.0 })
        }
        fn elevation_sigma_m(&self) -> f64 {
            8.0
        }
    }

    fn wp(lat: f64, lon: f64, alt: f32) -> MissionItem {
        MissionItem { kind: ItemKind::Waypoint, lat, lon, alt_rel_m: alt, param: 0.0 }
    }

    fn plan(items: Vec<MissionItem>) -> MissionPlan {
        MissionPlan {
            id: "M".into(),
            aircraft: 1,
            template: "corridor".into(),
            template_name: "Corridor inspection".into(),
            template_version: 1,
            mission_type: MissionType::Corridor,
            points: vec![],
            params: Default::default(),
            items,
            length_m: 0.0,
            duration_s: 300.0,
            created_utc_ms: 0,
            created_by: "pilot".into(),
        }
    }

    const HOME: Home = Home { lat: 8.98, lon: 38.75, alt_amsl_m: 2355.0 };

    fn status(r: &ValidationReport, name: &str) -> (CheckStatus, String) {
        let c = r.checks.iter().find(|c| c.name == name).unwrap();
        assert_eq!(c.name_tr.render(), c.name);
        assert_eq!(c.detail_tr.render(), c.detail);
        (c.status, c.detail.clone())
    }

    #[test]
    fn without_maps_both_ground_checks_stay_unknown() {
        let p = plan(vec![wp(8.98, 38.75, 40.0), wp(8.981, 38.751, 40.0)]);
        let r = validate(&p, Some(&HOME), Some(90.0), &Limits::default(), &NoGround);
        assert!(r.ok);
        assert_eq!(status(&r, "Offline map").0, CheckStatus::Unknown);
        assert_eq!(status(&r, "Terrain clearance").0, CheckStatus::Unknown);
        // A station that requires maps refuses the plan.
        let strict = Limits { require_map_coverage: true, ..Limits::default() };
        let r = validate(&p, Some(&HOME), Some(90.0), &strict, &NoGround);
        assert!(!r.ok);
        assert_eq!(status(&r, "Offline map").0, CheckStatus::Fail);
    }

    #[test]
    fn a_route_leaving_the_map_is_a_warning_or_a_refusal() {
        let g = TestGround { with_map: true, with_elevation: false };
        let inside = plan(vec![wp(8.98, 38.75, 40.0), wp(8.981, 38.751, 40.0)]);
        let r = validate(&inside, Some(&HOME), Some(90.0), &Limits::default(), &g);
        let (s, d) = status(&r, "Offline map");
        assert_eq!((s, d.as_str()), (CheckStatus::Pass, "the whole route is inside Test area 1.0.0"));

        let leaving = plan(vec![wp(8.98, 38.75, 40.0), wp(8.98, 38.765, 40.0)]);
        let r = validate(&leaving, Some(&HOME), Some(90.0), &Limits::default(), &g);
        let (s, d) = status(&r, "Offline map");
        assert_eq!(s, CheckStatus::Unknown, "a warning, not a pass");
        assert!(d.contains("% of the route is outside"), "{d}");
        assert!(r.ok, "warnings do not block");
        let strict = Limits { require_map_coverage: true, ..Limits::default() };
        assert!(!validate(&leaving, Some(&HOME), Some(90.0), &strict, &g).ok);
    }

    #[test]
    fn terrain_clearance_uses_the_installed_elevation() {
        let g = TestGround { with_map: true, with_elevation: true };
        // West of the wall at 40 m: 40 m above the ground.
        let low = plan(vec![wp(8.98, 38.75, 40.0), wp(8.98, 38.754, 40.0)]);
        let r = validate(&low, Some(&HOME), Some(90.0), &Limits::default(), &g);
        let (s, d) = status(&r, "Terrain clearance");
        assert_eq!(s, CheckStatus::Pass, "{d}");
        assert!(d.starts_with("lowest 40 m above the ground"), "{d}");

        // Across the 100 m wall at 60 m above home: 40 m into the hill.
        let into = plan(vec![wp(8.98, 38.75, 60.0), wp(8.98, 38.758, 60.0)]);
        let r = validate(&into, Some(&HOME), Some(90.0), &Limits::default(), &g);
        let (s, d) = status(&r, "Terrain clearance");
        assert_eq!(s, CheckStatus::Fail);
        assert!(d.starts_with("only -40 m above the ground"), "{d}");
        assert!(!r.ok);

        // No home: unknown, never guessed.
        assert_eq!(status(&validate(&low, None, Some(90.0), &Limits::default(), &g), "Terrain clearance").0, CheckStatus::Unknown);
        // Elevation for only part of the route: unknown.
        struct Half;
        impl Ground for Half {
            fn map_areas(&self) -> Vec<String> {
                vec![]
            }
            fn map_at(&self, _: f64, _: f64) -> Option<String> {
                None
            }
            fn elevation_m(&self, _: f64, lon: f64) -> Option<f64> {
                (lon < 38.752).then_some(2355.0)
            }
            fn elevation_sigma_m(&self) -> f64 {
                8.0
            }
        }
        let (s, d) = status(&validate(&low, Some(&HOME), Some(90.0), &Limits::default(), &Half), "Terrain clearance");
        assert_eq!(s, CheckStatus::Unknown);
        assert!(d.starts_with("no elevation for"), "{d}");
    }

    #[test]
    fn the_legs_out_from_home_and_back_are_checked_too() {
        let g = TestGround { with_map: true, with_elevation: true };
        // Home is east of the 100 m wall. The corridor itself is west of it, 40 m above level
        // ground, but the aircraft crosses the wall on the way out and back.
        let home = Home { lat: 8.98, lon: 38.757, alt_amsl_m: 2455.0 };
        let take_off = MissionItem { kind: ItemKind::Takeoff, lat: home.lat, lon: home.lon, alt_rel_m: 30.0, param: 0.0 };
        let rtl = MissionItem { kind: ItemKind::ReturnToLaunch, lat: 0.0, lon: 0.0, alt_rel_m: 0.0, param: 0.0 };
        let corridor = |out: Vec<MissionItem>| {
            let mut items = vec![take_off.clone()];
            items.extend(out);
            items.push(rtl.clone());
            plan(items)
        };
        // Take-off to 30 m, then down to the corridor at -60 m above home (40 m over the lower
        // ground): the descent crosses the wall too low.
        let p = corridor(vec![wp(8.98, 38.750, -60.0), wp(8.981, 38.750, -60.0)]);
        let (s, d) = status(&validate(&p, Some(&home), Some(90.0), &Limits::default(), &g), "Terrain clearance");
        assert_eq!(s, CheckStatus::Fail, "{d}");
        // The return leg alone: the corridor is reached high, but home is flown back to at the
        // last altitude, which is under the wall.
        let p = corridor(vec![wp(8.98, 38.750, 30.0), wp(8.981, 38.750, -60.0)]);
        let (s, d) = status(&validate(&p, Some(&home), Some(90.0), &Limits::default(), &g), "Terrain clearance");
        assert_eq!(s, CheckStatus::Fail, "{d}");
        // High enough all the way: passes, and the return leg is part of the map check.
        let p = corridor(vec![wp(8.98, 38.750, 30.0), wp(8.981, 38.750, 30.0)]);
        let r = validate(&p, Some(&home), Some(90.0), &Limits::default(), &g);
        assert_eq!(status(&r, "Terrain clearance").0, CheckStatus::Pass);
        assert_eq!(status(&r, "Offline map").0, CheckStatus::Pass);
    }
}
