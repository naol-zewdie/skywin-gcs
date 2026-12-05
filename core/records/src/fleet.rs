//! Maintenance counters and the fleet view (DP-03, DP-04), derived from mission records.
//!
//! Flight hours are take-off to landing per record. A maintenance item counts the hours flown
//! since it was last marked done. Battery cycles are flights flown with that battery ID.

use crate::{err, Records, Result};
use serde::Deserialize;
use skywin_proto::api::{BatteryInfo, FleetAircraft, FleetState, MaintenanceItem, Text};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
pub struct HourRule {
    pub id: String,
    pub text: String,
    pub every_hours: f32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BatteryRule {
    pub max_cycles: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Rules {
    pub aircraft: Vec<HourRule>,
    pub batteries: BatteryRule,
    /// FlightLens verdicts that put an aircraft in "check required".
    pub check_on_verdicts: Vec<String>,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            aircraft: vec![HourRule { id: "airframe_inspection".into(), text: "Airframe inspection".into(), every_hours: 25.0 }],
            batteries: BatteryRule { max_cycles: 200 },
            check_on_verdicts: vec!["problem".into()],
        }
    }
}

pub fn load_rules(path: &Path) -> std::result::Result<Rules, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let r: Rules = serde_yaml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if let Some(bad) = r.aircraft.iter().find(|i| i.every_hours <= 0.0) {
        return Err(format!("{}: {} needs a positive every_hours", path.display(), bad.id));
    }
    Ok(r)
}

/// One flight from any record store (a station's SQLite or the operations server).
#[derive(Debug, Clone, PartialEq)]
pub struct Flight {
    pub aircraft: String,
    pub takeoff: u64,
    /// `None` when the landing time is unknown (for example a lost link); the flight counts,
    /// its hours do not.
    pub landing: Option<u64>,
    pub verdict: Option<String>,
    pub report: Option<String>,
    pub batteries: Vec<String>,
}

impl Flight {
    fn hours(&self) -> f32 {
        match self.landing {
            Some(l) if l > self.takeoff => (l - self.takeoff) as f32 / 3.6e6,
            _ => 0.0,
        }
    }
}

/// What maintenance staff have recorded: when each item was last done per aircraft, and
/// whether an aircraft is out of service (with the note).
#[derive(Debug, Clone, Default)]
pub struct History {
    pub last_done: HashMap<(String, String), u64>,
    pub status: HashMap<String, (bool, Option<String>)>,
}

impl History {
    /// An item marked done at `t`; the latest time wins.
    pub fn done(&mut self, aircraft: &str, item: &str, t: u64) {
        let e = self.last_done.entry((aircraft.to_string(), item.to_string())).or_insert(t);
        *e = (*e).max(t);
    }
}

/// The fleet and battery views from flights (sorted by take-off) and maintenance history.
/// `known` lists configured aircraft (name, MAVLink system id) so never-flown ones show too;
/// `flying` holds the names flying right now.
pub fn derive(
    flights: &[Flight],
    history: &History,
    known: &[(Option<u8>, String)],
    rules: &Rules,
    flying: &HashSet<String>,
) -> (Vec<FleetAircraft>, Vec<BatteryInfo>) {
    let mut names: BTreeMap<String, Option<u8>> = known.iter().map(|(id, n)| (n.clone(), *id)).collect();
    for f in flights {
        names.entry(f.aircraft.clone()).or_insert(None);
    }
    let mut out = Vec::new();
    for (name, id) in names {
        let mine: Vec<&Flight> = flights.iter().filter(|f| f.aircraft == name).collect();
        let hours = |since: u64| mine.iter().filter(|f| f.takeoff >= since).map(|f| f.hours()).sum::<f32>();
        let items: Vec<MaintenanceItem> = rules
            .aircraft
            .iter()
            .map(|r| {
                let last = history.last_done.get(&(name.clone(), r.id.clone())).copied();
                let used = hours(last.unwrap_or(0));
                MaintenanceItem {
                    id: r.id.clone(),
                    text: r.text.clone(),
                    used,
                    limit: r.every_hours,
                    unit: "h".into(),
                    due: used >= r.every_hours,
                    last_done_utc_ms: last,
                }
            })
            .collect();
        let last = mine.last();
        let last_verdict = mine.iter().rev().find_map(|f| f.verdict.clone());
        let last_report = mine.iter().rev().find_map(|f| f.report.clone());
        let (in_maint, note) = history.status.get(&name).cloned().unwrap_or((false, None));
        // The item names are data, translated by the stations by their English (DATA_TEXTS).
        let mut reasons: Vec<Text> = items
            .iter()
            .filter(|i| i.due)
            .map(|i| {
                Text::new("{item} due ({used} of {limit} h)")
                    .var("item", Text::lit(i.text.as_str()))
                    .var("used", format!("{:.1}", i.used))
                    .var("limit", format!("{:.0}", i.limit))
            })
            .collect();
        if let Some(v) = last_verdict.as_deref().filter(|v| rules.check_on_verdicts.iter().any(|c| c == v)) {
            reasons.push(Text::new("Last FlightLens verdict: {verdict}").var("verdict", v));
        }
        let state = if flying.contains(&name) {
            FleetState::Flying
        } else if in_maint {
            FleetState::InMaintenance
        } else if !reasons.is_empty() {
            FleetState::CheckRequired
        } else {
            FleetState::Ready
        };
        if in_maint {
            reasons.insert(
                0,
                match note.as_deref() {
                    Some(n) => Text::new("In maintenance: {note}").var("note", n),
                    None => Text::new("In maintenance"),
                },
            );
        }
        out.push(FleetAircraft {
            name: name.clone(),
            system_id: id,
            state,
            reasons: reasons.iter().map(Text::render).collect(),
            reasons_tr: reasons,
            flights: mine.len() as u32,
            hours: hours(0),
            last_flight_utc_ms: last.map(|f| f.landing.unwrap_or(f.takeoff)),
            last_verdict,
            last_report_url: last_report,
            items,
            maintenance_note: note,
        });
    }

    let mut batteries: BTreeMap<&str, (u32, u64)> = BTreeMap::new();
    for f in flights {
        for b in &f.batteries {
            let e = batteries.entry(b.as_str()).or_insert((0, 0));
            e.0 += 1;
            e.1 = e.1.max(f.takeoff);
        }
    }
    let batteries = batteries
        .into_iter()
        .map(|(id, (cycles, last))| BatteryInfo {
            id: id.to_string(),
            cycles,
            max_cycles: rules.batteries.max_cycles,
            due: cycles >= rules.batteries.max_cycles,
            last_used_utc_ms: Some(last),
        })
        .collect();
    (out, batteries)
}

impl Records {
    /// Every flown flight (take-off recorded), oldest first.
    pub fn flights(&self) -> Result<Vec<Flight>> {
        let mut st = self
            .conn
            .prepare(
                "SELECT r.aircraft_name, r.takeoff_utc_ms, r.landing_utc_ms, y.verdict, y.report_url,
                        (SELECT group_concat(b.battery, char(31)) FROM record_batteries b WHERE b.record_id = r.id)
                 FROM records r LEFT JOIN sync y ON y.record_id = r.id
                 WHERE r.takeoff_utc_ms IS NOT NULL
                 ORDER BY r.takeoff_utc_ms",
            )
            .map_err(err)?;
        let rows = st
            .query_map([], |r| {
                let batteries: Option<String> = r.get(5)?;
                Ok(Flight {
                    aircraft: r.get(0)?,
                    takeoff: r.get::<_, i64>(1)? as u64,
                    landing: r.get::<_, Option<i64>>(2)?.map(|x| x as u64),
                    verdict: r.get(3)?,
                    report: r.get(4)?,
                    batteries: batteries.map(|b| b.split('\u{1f}').map(String::from).collect()).unwrap_or_default(),
                })
            })
            .map_err(err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(err)
    }

    fn history(&self) -> Result<History> {
        let mut h = History::default();
        let mut st = self.conn.prepare("SELECT aircraft, item, MAX(t_utc_ms) FROM maintenance_done GROUP BY aircraft, item").map_err(err)?;
        let rows = st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)? as u64)))
            .map_err(err)?;
        for row in rows {
            let (a, i, t) = row.map_err(err)?;
            h.done(&a, &i, t);
        }
        let mut st = self.conn.prepare("SELECT aircraft, in_maintenance, note FROM fleet_status").map_err(err)?;
        let rows = st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?, r.get::<_, Option<String>>(2)?)))
            .map_err(err)?;
        for row in rows {
            let (a, on, note) = row.map_err(err)?;
            h.status.insert(a, (on, note));
        }
        Ok(h)
    }

    /// The fleet: every configured aircraft plus any that appear in records.
    /// `known` maps names to MAVLink system ids; `flying` holds names flying right now.
    pub fn fleet(&self, known: &[(Option<u8>, String)], rules: &Rules, flying: &HashSet<String>) -> Result<(Vec<FleetAircraft>, Vec<BatteryInfo>)> {
        Ok(derive(&self.flights()?, &self.history()?, known, rules, flying))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NewRecord;
    use skywin_proto::api::MissionOutcome;

    const H: u64 = 3_600_000;

    fn flight(r: &Records, id: &str, aircraft: &str, start_h: u64, hours: u64, battery: &str) {
        r.create(
            &NewRecord {
                id,
                aircraft: 1,
                aircraft_name: aircraft,
                station: "s",
                procedure_id: "standard",
                procedure_name: "Standard",
                procedure_version: 2,
                mission: None,
                tlog: None,
                started_utc_ms: start_h * H,
            },
            &[],
        )
        .unwrap();
        r.set_takeoff(id, start_h * H).unwrap();
        r.set_landing(id, (start_h + hours) * H).unwrap();
        r.add_battery(id, battery).unwrap();
        r.close(id, MissionOutcome::Completed, None, "c", (start_h + hours) * H).unwrap();
    }

    fn rules() -> Rules {
        Rules {
            aircraft: vec![HourRule { id: "airframe".into(), text: "Airframe inspection".into(), every_hours: 25.0 }],
            batteries: BatteryRule { max_cycles: 2 },
            check_on_verdicts: vec!["problem".into()],
        }
    }

    #[test]
    fn hours_items_and_states() {
        let r = Records::in_memory().unwrap();
        for i in 0..13 {
            flight(&r, &format!("R{i}"), "SW-01", i * 10, 2, "B1");
        }
        flight(&r, "X", "SW-02", 1, 1, "B2");
        let known = vec![(Some(1), "SW-01".to_string()), (Some(2), "SW-02".to_string()), (Some(3), "SW-03".to_string())];
        let (fleet, batteries) = r.fleet(&known, &rules(), &HashSet::new()).unwrap();
        let sw1 = fleet.iter().find(|a| a.name == "SW-01").unwrap();
        assert_eq!((sw1.flights, sw1.hours), (13, 26.0));
        assert!(sw1.items[0].due);
        assert_eq!(sw1.state, FleetState::CheckRequired);
        assert!(sw1.reasons[0].contains("Airframe inspection due (26.0 of 25 h)"));
        assert_eq!(fleet.iter().find(|a| a.name == "SW-03").unwrap().state, FleetState::Ready, "never flown");

        // Inspection done: the counter restarts from now.
        r.maintenance_done("SW-01", "airframe", "c", Some("ok"), 200 * H).unwrap();
        let (fleet, _) = r.fleet(&known, &rules(), &HashSet::new()).unwrap();
        let sw1 = fleet.iter().find(|a| a.name == "SW-01").unwrap();
        assert_eq!((sw1.items[0].used, sw1.state), (0.0, FleetState::Ready));

        // Batteries: B1 is past its cycle limit.
        let b1 = batteries.iter().find(|b| b.id == "B1").unwrap();
        assert_eq!((b1.cycles, b1.due), (13, true));

        // Flying beats everything; maintenance beats check-required.
        r.set_in_maintenance("SW-02", true, Some("motor 3 noisy"), "c", 0).unwrap();
        let flying: HashSet<String> = ["SW-01".to_string()].into();
        let (fleet, _) = r.fleet(&known, &rules(), &flying).unwrap();
        assert_eq!(fleet.iter().find(|a| a.name == "SW-01").unwrap().state, FleetState::Flying);
        let sw2 = fleet.iter().find(|a| a.name == "SW-02").unwrap();
        assert_eq!(sw2.state, FleetState::InMaintenance);
        assert_eq!(sw2.reasons[0], "In maintenance: motor 3 noisy");
    }

    #[test]
    fn a_problem_verdict_requires_a_check() {
        let r = Records::in_memory().unwrap();
        flight(&r, "R1", "SW-01", 0, 1, "B1");
        r.enqueue_log("R1", "p", "s", 1).unwrap();
        r.sync_done("R1", Some("problem"), Some(40), Some(2), Some(0), "u").unwrap();
        let (fleet, _) = r.fleet(&[], &rules(), &HashSet::new()).unwrap();
        assert_eq!(fleet[0].state, FleetState::CheckRequired);
        assert_eq!(fleet[0].last_verdict.as_deref(), Some("problem"));
    }

    #[test]
    fn a_flight_with_no_landing_time_counts_but_adds_no_hours() {
        let f = |takeoff, landing| Flight {
            aircraft: "SW-01".into(),
            takeoff,
            landing,
            verdict: None,
            report: None,
            batteries: vec!["B1".into()],
        };
        let mut h = History::default();
        h.done("SW-01", "airframe", 5 * H);
        h.done("SW-01", "airframe", 3 * H);
        let (fleet, batteries) = derive(&[f(0, Some(2 * H)), f(10 * H, None), f(20 * H, Some(23 * H))], &h, &[], &rules(), &HashSet::new());
        assert_eq!((fleet[0].flights, fleet[0].hours), (3, 5.0));
        assert_eq!(fleet[0].items[0].used, 3.0, "only flights since the latest done (5 h)");
        assert_eq!(fleet[0].items[0].last_done_utc_ms, Some(5 * H));
        assert_eq!((batteries[0].cycles, batteries[0].last_used_utc_ms), (3, Some(20 * H)));
    }

    #[test]
    fn shipped_rules_load() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/maintenance.yaml");
        let r = load_rules(&p).unwrap();
        assert!(!r.aircraft.is_empty());
    }
}
