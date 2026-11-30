//! Progress along a mission while it is flown (MD-02).
//!
//! The route is home -> each navigation waypoint -> home. PX4 reports the item it is flying
//! to (MISSION_CURRENT); legs before it are done, and the current leg is done up to the
//! aircraft's projection onto it. Survey lines are the generator's waypoint pairs.

use crate::generate::{dist_m, Local};
use skywin_proto::api::{ItemKind, MissionItem, MissionProgress};

pub struct Inputs<'a> {
    pub items: &'a [MissionItem],
    pub survey: bool,
    pub current_seq: Option<u16>,
    pub position: Option<[f64; 2]>,
    pub home: Option<[f64; 2]>,
    pub battery_pct: Option<f32>,
    pub battery_rate_pct_min: Option<f32>,
    pub photos: Option<u32>,
}

/// Fraction (0..1) of the leg a->b already flown, from the aircraft's projection onto it.
fn along(a: [f64; 2], b: [f64; 2], p: [f64; 2]) -> f64 {
    let l = Local::new(a[0], a[1]);
    let (bx, by) = l.to_xy(b[0], b[1]);
    let (px, py) = l.to_xy(p[0], p[1]);
    let len2 = bx * bx + by * by;
    if len2 < 1e-6 {
        return 1.0;
    }
    ((px * bx + py * by) / len2).clamp(0.0, 1.0)
}

pub fn progress(i: &Inputs) -> Option<MissionProgress> {
    let home = i.home?;
    let current = i.current_seq? as usize;
    // (item index, point) of every navigation waypoint.
    let wps: Vec<(usize, [f64; 2])> = i
        .items
        .iter()
        .enumerate()
        .filter(|(_, it)| it.kind == ItemKind::Waypoint)
        .map(|(n, it)| (n, [it.lat, it.lon]))
        .collect();
    if wps.is_empty() {
        return None;
    }
    let speed = i
        .items
        .iter()
        .find(|it| it.kind == ItemKind::ChangeSpeed && it.param > 0.0)
        .map_or(5.0, |it| it.param as f64);

    // Legs: home -> wp0 -> ... -> wpN -> home. Leg k ends at waypoint k; the last leg ends home.
    let mut points = vec![home];
    points.extend(wps.iter().map(|w| w.1));
    points.push(home);
    let legs: Vec<f64> = points.windows(2).map(|w| dist_m(w[0], w[1])).collect();
    let total: f64 = legs.iter().sum();

    // Which leg is being flown: the first waypoint at or after the current item.
    let leg = wps.iter().position(|(n, _)| *n >= current).unwrap_or(wps.len());
    let mut done: f64 = legs[..leg].iter().sum();
    if let Some(p) = i.position {
        done += legs[leg] * along(points[leg], points[leg + 1], p);
    }
    let done = done.min(total);
    let remaining = total - done;

    let (lines_done, lines_total, covered, photos_planned) = if i.survey {
        let total_lines = wps.len() / 2;
        let covered: Vec<u32> = (0..total_lines).filter(|l| leg > 2 * l + 1).map(|l| l as u32).collect();
        let trigger = i.items.iter().find(|it| it.kind == ItemKind::CameraTriggerDistance && it.param > 0.0).map(|it| it.param as f64);
        let line_len: f64 = (0..total_lines).map(|l| dist_m(wps[2 * l].1, wps[2 * l + 1].1)).sum();
        let planned = trigger.map(|t| (line_len / t).round() as u32 + total_lines as u32);
        (Some(covered.len() as u32), Some(total_lines as u32), covered, planned)
    } else {
        (None, None, vec![], None)
    };

    let eta = remaining / speed;
    let battery = match (i.battery_pct, i.battery_rate_pct_min) {
        (Some(b), Some(r)) => Some((b as f64 - r as f64 * eta / 60.0) as f32),
        _ => None,
    };
    Some(MissionProgress {
        percent: (100.0 * done / total) as f32,
        remaining_m: remaining as f32,
        lines_done,
        lines_total,
        lines_covered: covered,
        photos: if i.survey { i.photos } else { None },
        photos_planned,
        eta_s: Some(eta as f32),
        battery_at_finish_pct: battery,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wp(lat: f64, lon: f64) -> MissionItem {
        MissionItem { kind: ItemKind::Waypoint, lat, lon, alt_rel_m: 40.0, param: 0.0 }
    }
    fn cmd(kind: ItemKind, param: f32) -> MissionItem {
        MissionItem { kind, lat: 0.0, lon: 0.0, alt_rel_m: 0.0, param }
    }

    /// Two survey lines 100 m long, 40 m apart, 100 m north of home.
    fn survey() -> Vec<MissionItem> {
        let l = Local::new(9.0, 38.0);
        let p = |x: f64, y: f64| {
            let (a, b) = l.to_ll(x, y);
            wp(a, b)
        };
        vec![
            MissionItem { kind: ItemKind::Takeoff, lat: 9.0, lon: 38.0, alt_rel_m: 40.0, param: 0.0 },
            cmd(ItemKind::ChangeSpeed, 10.0),
            cmd(ItemKind::CameraTriggerDistance, 25.0),
            p(0.0, 100.0),
            p(0.0, 200.0),
            p(40.0, 200.0),
            p(40.0, 100.0),
            cmd(ItemKind::CameraTriggerDistance, 0.0),
            cmd(ItemKind::ReturnToLaunch, 0.0),
        ]
    }

    fn inputs(items: &[MissionItem], seq: u16, pos: [f64; 2]) -> Inputs<'_> {
        Inputs {
            items,
            survey: true,
            current_seq: Some(seq),
            position: Some(pos),
            home: Some([9.0, 38.0]),
            battery_pct: Some(80.0),
            battery_rate_pct_min: Some(3.0),
            photos: Some(4),
        }
    }

    #[test]
    fn halfway_along_the_first_line() {
        let items = survey();
        let l = Local::new(9.0, 38.0);
        let (lat, lon) = l.to_ll(0.0, 150.0);
        // Flying to item 4 (end of line 0), halfway there.
        let p = progress(&inputs(&items, 4, [lat, lon])).unwrap();
        // Route: 100 + 100 + 40 + 100 + 107.7 (back to home from (40, 100)) = 447.7 m; done 150 m.
        let total = 340.0 + 40f64.hypot(100.0);
        assert!((p.percent as f64 - 100.0 * 150.0 / total).abs() < 0.2, "{}", p.percent);
        assert_eq!((p.lines_done, p.lines_total), (Some(0), Some(2)));
        // 200 m of lines / 25 m + 2 = 10 photos planned.
        assert_eq!(p.photos_planned, Some(10));
        // 297.7 m left at 10 m/s = 29.8 s; at 3 %/min that uses 1.49 %.
        let eta = (total - 150.0) / 10.0;
        assert!((p.eta_s.unwrap() as f64 - eta).abs() < 0.2);
        assert!((p.battery_at_finish_pct.unwrap() as f64 - (80.0 - 3.0 * eta / 60.0)).abs() < 0.05);
    }

    #[test]
    fn lines_complete_in_order_and_return_counts() {
        let items = survey();
        let l = Local::new(9.0, 38.0);
        let (lat, lon) = l.to_ll(40.0, 150.0);
        // Flying the second line (to item 6): line 0 is covered.
        let p = progress(&inputs(&items, 6, [lat, lon])).unwrap();
        assert_eq!(p.lines_covered, vec![0]);
        // Returning (current item is RTL): both lines covered.
        let p = progress(&inputs(&items, 8, [9.0005, 38.0])).unwrap();
        assert_eq!(p.lines_covered, vec![0, 1]);
        assert!(p.percent > 85.0);
    }

    #[test]
    fn nothing_without_home_or_progress() {
        let items = survey();
        let mut i = inputs(&items, 4, [9.0, 38.0]);
        i.home = None;
        assert!(progress(&i).is_none());
        let mut i = inputs(&items, 4, [9.0, 38.0]);
        i.current_seq = None;
        assert!(progress(&i).is_none());
    }
}
