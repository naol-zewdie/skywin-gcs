//! Maintenance counters and the fleet view (DP-03, DP-04), derived from mission records.
//!
//! Flight hours are take-off to landing per record. A maintenance item counts the hours flown
//! since it was last marked done. Battery cycles are flights flown with that battery ID.

use crate::{err, Records, Result};
use rusqlite::params;
use serde::Deserialize;
use skywin_proto::api::{BatteryInfo, FleetAircraft, FleetState, MaintenanceItem};
use std::collections::{BTreeMap, HashSet};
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

struct Flight {
    aircraft: String,
    takeoff: u64,
    landing: u64,
    verdict: Option<String>,
    report: Option<String>,
}

impl Records {
    fn flights(&self) -> Result<Vec<Flight>> {
        let mut st = self
            .conn
            .prepare(
                "SELECT r.aircraft_name, r.takeoff_utc_ms, r.landing_utc_ms, y.verdict, y.report_url
                 FROM records r LEFT JOIN sync y ON y.record_id = r.id
                 WHERE r.takeoff_utc_ms IS NOT NULL AND r.landing_utc_ms IS NOT NULL AND r.landing_utc_ms > r.takeoff_utc_ms
                 ORDER BY r.takeoff_utc_ms",
            )
            .map_err(err)?;
        let rows = st
            .query_map([], |r| {
                Ok(Flight {
                    aircraft: r.get(0)?,
                    takeoff: r.get::<_, i64>(1)? as u64,
                    landing: r.get::<_, i64>(2)? as u64,
                    verdict: r.get(3)?,
                    report: r.get(4)?,
                })
            })
            .map_err(err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(err)
    }

    fn last_done(&self, aircraft: &str, item: &str) -> Result<Option<u64>> {
        self.conn
            .query_row("SELECT MAX(t_utc_ms) FROM maintenance_done WHERE aircraft = ?1 AND item = ?2", params![aircraft, item], |r| {
                r.get::<_, Option<i64>>(0)
            })
            .map(|v| v.map(|x| x as u64))
            .map_err(err)
    }

    fn status_flag(&self, aircraft: &str) -> Result<(bool, Option<String>)> {
        use rusqlite::OptionalExtension;
        Ok(self
            .conn
            .query_row("SELECT in_maintenance, note FROM fleet_status WHERE aircraft = ?1", [aircraft], |r| {
                Ok((r.get::<_, bool>(0)?, r.get::<_, Option<String>>(1)?))
            })
            .optional()
            .map_err(err)?
            .unwrap_or((false, None)))
    }

    /// The fleet: every configured aircraft plus any that appear in records.
    /// `known` maps names to MAVLink system ids; `flying` holds names flying right now.
    pub fn fleet(&self, known: &[(Option<u8>, String)], rules: &Rules, flying: &HashSet<String>) -> Result<(Vec<FleetAircraft>, Vec<BatteryInfo>)> {
        let flights = self.flights()?;
        let mut names: BTreeMap<String, Option<u8>> = known.iter().map(|(id, n)| (n.clone(), *id)).collect();
        for f in &flights {
            names.entry(f.aircraft.clone()).or_insert(None);
        }
        let mut out = Vec::new();
        for (name, id) in names {
            let mine: Vec<&Flight> = flights.iter().filter(|f| f.aircraft == name).collect();
            let hours = |since: u64| mine.iter().filter(|f| f.takeoff >= since).map(|f| (f.landing - f.takeoff) as f32 / 3.6e6).sum::<f32>();
            let mut items = Vec::new();
            for r in &rules.aircraft {
                let last = self.last_done(&name, &r.id)?;
                let used = hours(last.unwrap_or(0));
                items.push(MaintenanceItem {
                    id: r.id.clone(),
                    text: r.text.clone(),
                    used,
                    limit: r.every_hours,
                    unit: "h".into(),
                    due: used >= r.every_hours,
                    last_done_utc_ms: last,
                });
            }
            let last = mine.last();
            let last_verdict = mine.iter().rev().find_map(|f| f.verdict.clone());
            let last_report = mine.iter().rev().find_map(|f| f.report.clone());
            let (in_maint, note) = self.status_flag(&name)?;
            let mut reasons: Vec<String> = items.iter().filter(|i| i.due).map(|i| format!("{} due ({:.1} of {:.0} h)", i.text, i.used, i.limit)).collect();
            if let Some(v) = last_verdict.as_deref().filter(|v| rules.check_on_verdicts.iter().any(|c| c == v)) {
                reasons.push(format!("Last FlightLens verdict: {v}"));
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
                reasons.insert(0, format!("In maintenance{}", note.as_deref().map_or(String::new(), |n| format!(": {n}"))));
            }
            out.push(FleetAircraft {
                name: name.clone(),
                system_id: id,
                state,
                reasons,
                flights: mine.len() as u32,
                hours: hours(0),
                last_flight_utc_ms: last.map(|f| f.landing),
                last_verdict,
                last_report_url: last_report,
                items,
                maintenance_note: note,
            });
        }

        let mut st = self
            .conn
            .prepare(
                "SELECT b.battery, COUNT(*), MAX(r.takeoff_utc_ms) FROM record_batteries b JOIN records r ON r.id = b.record_id
                 WHERE r.takeoff_utc_ms IS NOT NULL GROUP BY b.battery ORDER BY b.battery",
            )
            .map_err(err)?;
        let batteries = st
            .query_map([], |r| {
                let cycles = r.get::<_, i64>(1)? as u32;
                Ok(BatteryInfo {
                    id: r.get(0)?,
                    cycles,
                    max_cycles: rules.batteries.max_cycles,
                    due: cycles >= rules.batteries.max_cycles,
                    last_used_utc_ms: r.get::<_, Option<i64>>(2)?.map(|x| x as u64),
                })
            })
            .map_err(err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(err)?;
        Ok((out, batteries))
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
    fn shipped_rules_load() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/maintenance.yaml");
        let r = load_rules(&p).unwrap();
        assert!(!r.aircraft.is_empty());
    }
}
