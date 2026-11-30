//! Mission validation. Each check passes, fails, or is *unknown* when the data or model it
//! needs is missing; unknown is shown to the operator and never treated as a pass.

use serde::Deserialize;
use skywin_proto::api::{CheckStatus, Home, ItemKind, MissionPlan, ValidationCheck, ValidationReport};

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
        }
    }
}

fn check(name: &str, status: CheckStatus, detail: String) -> ValidationCheck {
    ValidationCheck { name: name.into(), status, detail }
}

pub fn validate(plan: &MissionPlan, home: Option<&Home>, battery_pct: Option<f32>, limits: &Limits) -> ValidationReport {
    use CheckStatus::*;
    let mut checks = Vec::new();
    let flown: Vec<_> = plan.items.iter().filter(|i| matches!(i.kind, ItemKind::Waypoint | ItemKind::Takeoff)).collect();

    let (lo, hi) = flown.iter().fold((f32::MAX, f32::MIN), |(a, b), i| (a.min(i.alt_rel_m), b.max(i.alt_rel_m)));
    checks.push(if lo >= limits.min_alt_m && hi <= limits.max_alt_m {
        check("Altitude", Pass, format!("{lo:.0}–{hi:.0} m above home, limits {:.0}–{:.0} m", limits.min_alt_m, limits.max_alt_m))
    } else {
        check("Altitude", Fail, format!("{lo:.0}–{hi:.0} m is outside {:.0}–{:.0} m", limits.min_alt_m, limits.max_alt_m))
    });

    checks.push(match home {
        Some(h) => {
            let far = flown
                .iter()
                .map(|i| crate::generate::dist_m([h.lat, h.lon], [i.lat, i.lon]))
                .fold(0.0, f64::max);
            if far <= limits.max_range_m {
                check("Range from home", Pass, format!("furthest point {far:.0} m, limit {:.0} m", limits.max_range_m))
            } else {
                check("Range from home", Fail, format!("furthest point {far:.0} m is beyond {:.0} m", limits.max_range_m))
            }
        }
        None => check("Range from home", Unknown, "home position not known yet".into()),
    });

    let minutes = plan.duration_s / 60.0;
    let need = minutes * limits.consumption_pct_per_min;
    checks.push(match battery_pct {
        Some(b) => {
            let left = b - need;
            let detail = format!(
                "about {minutes:.0} min, uses ~{need:.0}% of {b:.0}%: lands with ~{left:.0}% (reserve {:.0}%)",
                limits.battery_reserve_pct
            );
            check("Battery margin", if left >= limits.battery_reserve_pct { Pass } else { Fail }, detail)
        }
        None => check("Battery margin", Unknown, format!("about {minutes:.0} min; battery level not known")),
    });

    checks.push(if plan.items.len() <= limits.max_items {
        check("Mission size", Pass, format!("{} items", plan.items.len()))
    } else {
        check("Mission size", Fail, format!("{} items, limit {}", plan.items.len(), limits.max_items))
    });

    checks.push(check(
        "Terrain clearance",
        Unknown,
        "no elevation model installed for this area; altitudes are above home, not above ground".into(),
    ));

    ValidationReport { ok: checks.iter().all(|c| c.status != Fail), checks }
}
