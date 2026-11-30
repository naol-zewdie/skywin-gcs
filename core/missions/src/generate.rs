//! Turn a template + drawn points + parameters into mission items.
//!
//! All geometry is done in a local east/north frame in metres around the first point
//! (equirectangular; accurate to well under 1 m over the few kilometres a mission covers).

use skywin_proto::api::{Home, ItemKind, MissionItem, MissionType};
use std::collections::BTreeMap;

const M_PER_DEG: f64 = 111_320.0;
/// Planning assumptions for the duration estimate (PX4 multicopter defaults, roughly).
const CLIMB_MS: f64 = 2.5;
const DESCENT_MS: f64 = 1.5;

#[derive(Debug, Clone, Copy)]
pub struct Local {
    lat0: f64,
    lon0: f64,
    cos0: f64,
}

impl Local {
    pub fn new(lat0: f64, lon0: f64) -> Self {
        Self { lat0, lon0, cos0: lat0.to_radians().cos() }
    }
    /// (east, north) in metres.
    pub fn to_xy(&self, lat: f64, lon: f64) -> (f64, f64) {
        ((lon - self.lon0) * M_PER_DEG * self.cos0, (lat - self.lat0) * M_PER_DEG)
    }
    pub fn to_ll(&self, x: f64, y: f64) -> (f64, f64) {
        (self.lat0 + y / M_PER_DEG, self.lon0 + x / (M_PER_DEG * self.cos0))
    }
}

pub fn dist_m(a: [f64; 2], b: [f64; 2]) -> f64 {
    let l = Local::new(a[0], a[1]);
    let (x, y) = l.to_xy(b[0], b[1]);
    x.hypot(y)
}

fn param(params: &BTreeMap<String, f64>, key: &str) -> Result<f64, String> {
    params.get(key).copied().ok_or_else(|| format!("missing parameter {key}"))
}

pub struct Generated {
    pub items: Vec<MissionItem>,
    /// Waypoints actually flown, [lat, lon], home excluded.
    pub path: Vec<[f64; 2]>,
    pub length_m: f64,
    pub duration_s: f64,
}

fn item(kind: ItemKind, p: [f64; 2], alt: f64, param: f64) -> MissionItem {
    MissionItem { kind, lat: p[0], lon: p[1], alt_rel_m: alt as f32, param: param as f32 }
}

fn command(kind: ItemKind, param: f64) -> MissionItem {
    MissionItem { kind, lat: 0.0, lon: 0.0, alt_rel_m: 0.0, param: param as f32 }
}

/// Lawnmower lines over a polygon. Lines run along `heading_deg` (0 = north-south), spaced
/// `spacing` metres apart, alternating direction. Concave areas are covered by their extent
/// on each line (some over-coverage), never under-covered.
pub fn survey_lines(points: &[[f64; 2]], spacing: f64, heading_deg: f64) -> Result<Vec<[f64; 2]>, String> {
    if points.len() < 3 {
        return Err("draw at least 3 corners for a survey area".into());
    }
    let local = Local::new(points[0][0], points[0][1]);
    let h = heading_deg.to_radians();
    let d = (h.sin(), h.cos()); // along-line unit vector (east, north)
    let n = (h.cos(), -h.sin()); // across-line unit vector
    let uv: Vec<(f64, f64)> = points
        .iter()
        .map(|p| {
            let (x, y) = local.to_xy(p[0], p[1]);
            (x * d.0 + y * d.1, x * n.0 + y * n.1)
        })
        .collect();
    let vmin = uv.iter().map(|p| p.1).fold(f64::MAX, f64::min);
    let vmax = uv.iter().map(|p| p.1).fold(f64::MIN, f64::max);
    if vmax - vmin < spacing / 2.0 {
        return Err(format!("the area is narrower than half the line spacing ({spacing:.0} m)"));
    }
    let mut out = Vec::new();
    let mut v = vmin + spacing / 2.0;
    let mut flip = false;
    while v < vmax {
        let mut us: Vec<f64> = Vec::new();
        for i in 0..uv.len() {
            let (a, b) = (uv[i], uv[(i + 1) % uv.len()]);
            if (a.1 <= v && v < b.1) || (b.1 <= v && v < a.1) {
                let t = (v - a.1) / (b.1 - a.1);
                us.push(a.0 + t * (b.0 - a.0));
            }
        }
        if us.len() >= 2 {
            let umin = us.iter().cloned().fold(f64::MAX, f64::min);
            let umax = us.iter().cloned().fold(f64::MIN, f64::max);
            let (u1, u2) = if flip { (umax, umin) } else { (umin, umax) };
            for u in [u1, u2] {
                let (x, y) = (u * d.0 + v * n.0, u * d.1 + v * n.1);
                let (lat, lon) = local.to_ll(x, y);
                out.push([lat, lon]);
            }
            flip = !flip;
        }
        v += spacing;
    }
    if out.is_empty() {
        return Err("no survey lines fit inside the area".into());
    }
    Ok(out)
}

pub fn generate(
    mission_type: MissionType,
    points: &[[f64; 2]],
    params: &BTreeMap<String, f64>,
    home: &Home,
) -> Result<Generated, String> {
    let alt = param(params, "altitude_m")?;
    let speed = param(params, "speed_ms")?;
    let home_p = [home.lat, home.lon];
    let path: Vec<[f64; 2]> = match mission_type {
        MissionType::Survey => survey_lines(points, param(params, "line_spacing_m")?, param(params, "line_heading_deg")?)?,
        MissionType::Patrol => {
            if points.len() < 2 {
                return Err("draw at least 2 points to patrol".into());
            }
            let laps = param(params, "laps")?.round().max(1.0) as usize;
            points.iter().cycle().take(points.len() * laps).copied().collect()
        }
        MissionType::Corridor => {
            if points.len() < 2 {
                return Err("draw the corridor with at least 2 points".into());
            }
            points.to_vec()
        }
    };

    let mut items = vec![item(ItemKind::Takeoff, home_p, alt, 0.0), command(ItemKind::ChangeSpeed, speed)];
    let survey = mission_type == MissionType::Survey;
    if survey {
        items.push(command(ItemKind::CameraTriggerDistance, param(params, "trigger_distance_m")?));
    }
    items.extend(path.iter().map(|p| item(ItemKind::Waypoint, *p, alt, 0.0)));
    if survey {
        items.push(command(ItemKind::CameraTriggerDistance, 0.0));
    }
    items.push(command(ItemKind::ReturnToLaunch, 0.0));

    let mut length = 0.0;
    let mut prev = home_p;
    for p in path.iter().chain(std::iter::once(&home_p)) {
        length += dist_m(prev, *p);
        prev = *p;
    }
    let duration = alt / CLIMB_MS + length / speed + alt / DESCENT_MS;
    Ok(Generated { items, path, length_m: length, duration_s: duration })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> Home {
        Home { lat: 8.98, lon: 38.75, alt_amsl_m: 2355.0 }
    }

    fn square(side_m: f64) -> Vec<[f64; 2]> {
        let l = Local::new(8.98, 38.75);
        [(0.0, 0.0), (side_m, 0.0), (side_m, side_m), (0.0, side_m)]
            .iter()
            .map(|(x, y)| {
                let (a, b) = l.to_ll(*x, *y);
                [a, b]
            })
            .collect()
    }

    #[test]
    fn survey_covers_the_area_with_alternating_lines() {
        let lines = survey_lines(&square(200.0), 40.0, 0.0).unwrap();
        // 200 m wide, 40 m spacing, first line at 20 m: 5 lines, 2 points each.
        assert_eq!(lines.len(), 10);
        let l = Local::new(8.98, 38.75);
        let xy: Vec<(f64, f64)> = lines.iter().map(|p| l.to_xy(p[0], p[1])).collect();
        // North-south lines: constant x per line, alternating direction.
        assert!((xy[0].0 - 20.0).abs() < 0.5 && (xy[1].0 - 20.0).abs() < 0.5, "{xy:?}");
        assert!(xy[0].1 < xy[1].1 && xy[2].1 > xy[3].1);
        assert!((xy[8].0 - 180.0).abs() < 0.5);
    }

    #[test]
    fn rotated_survey_lines_follow_the_heading() {
        let lines = survey_lines(&square(200.0), 40.0, 90.0).unwrap();
        let l = Local::new(8.98, 38.75);
        let (a, b) = (l.to_xy(lines[0][0], lines[0][1]), l.to_xy(lines[1][0], lines[1][1]));
        assert!((a.1 - b.1).abs() < 0.5, "east-west line has constant north");
    }

    #[test]
    fn narrow_area_is_rejected() {
        assert!(survey_lines(&square(10.0), 40.0, 0.0).is_err());
        assert!(survey_lines(&square(100.0)[..2], 40.0, 0.0).is_err());
    }

    #[test]
    fn survey_items_start_with_takeoff_and_end_with_return() {
        let params: BTreeMap<String, f64> = [
            ("altitude_m", 60.0),
            ("line_spacing_m", 40.0),
            ("line_heading_deg", 0.0),
            ("speed_ms", 10.0),
            ("trigger_distance_m", 25.0),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let g = generate(MissionType::Survey, &square(200.0), &params, &home()).unwrap();
        let kinds: Vec<ItemKind> = g.items.iter().map(|i| i.kind).collect();
        assert_eq!(kinds[0], ItemKind::Takeoff);
        assert_eq!(kinds[1], ItemKind::ChangeSpeed);
        assert_eq!(kinds[2], ItemKind::CameraTriggerDistance);
        assert_eq!(g.items[2].param, 25.0);
        assert_eq!(*kinds.last().unwrap(), ItemKind::ReturnToLaunch);
        assert_eq!(g.items[kinds.len() - 2].param, 0.0, "camera off before returning");
        assert!(g.items.iter().filter(|i| i.kind == ItemKind::Waypoint).all(|i| i.alt_rel_m == 60.0));
        assert!(g.length_m > 1000.0 && g.duration_s > g.length_m / 10.0);
    }

    #[test]
    fn patrol_repeats_laps() {
        let params: BTreeMap<String, f64> =
            [("altitude_m", 80.0), ("laps", 3.0), ("speed_ms", 8.0)].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        let g = generate(MissionType::Patrol, &square(100.0)[..3], &params, &home()).unwrap();
        assert_eq!(g.path.len(), 9);
    }
}
