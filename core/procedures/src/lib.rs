//! Guided procedures (PR-01..03).
//!
//! A procedure is data (YAML). A run walks its phases in order: a phase unlocks only when every
//! step before it has passed or been overridden, so no step is skipped without a recorded
//! override. Automatic checks are evaluated by the core from live telemetry. Phases can gate
//! commands (arm, takeoff): the command service asks [`Run::gate`] before sending them.

pub mod expr;

use expr::{Expr, Value, Vars};
use serde::Deserialize;
use skywin_proto::api::{
    AircraftState, CheckStatus, LandedState, LinkRole, LinkState, LinkStatus, MissionOutcome, MissionType, PhaseState,
    ProcedureInfo, Role, RunState, StepKind, StepState, StepStatus, Text,
};
use std::path::Path;

pub const ACTIONS: &[&str] = &["upload_mission"];

#[derive(Debug, Clone, Deserialize)]
pub struct StepDef {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: StepKind,
    pub text: String,
    #[serde(default = "pilot")]
    pub role: Role,
    #[serde(default)]
    pub check: Option<String>,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub action: Option<String>,
}

fn pilot() -> Role {
    Role::Pilot
}

#[derive(Debug, Clone, Deserialize)]
pub struct PhaseDef {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub gates: Vec<String>,
    pub steps: Vec<StepDef>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProcedureDef {
    pub id: String,
    pub name: String,
    pub version: u32,
    pub applies_to: Vec<MissionType>,
    pub override_role: Role,
    pub phases: Vec<PhaseDef>,
}

impl ProcedureDef {
    pub fn parse(text: &str) -> Result<Self, String> {
        let d: Self = serde_yaml::from_str(text).map_err(|e| e.to_string())?;
        let mut ids = std::collections::HashSet::new();
        for p in &d.phases {
            if p.steps.is_empty() {
                return Err(format!("phase {} has no steps", p.id));
            }
            for s in &p.steps {
                if !ids.insert(s.id.clone()) {
                    return Err(format!("step id {} is used twice", s.id));
                }
                match s.kind {
                    StepKind::Auto => {
                        let c = s.check.as_deref().ok_or_else(|| format!("auto step {} has no check", s.id))?;
                        expr::parse(c).map_err(|e| format!("step {}: {e}", s.id))?;
                    }
                    StepKind::Value if s.min.is_none() && s.max.is_none() => {
                        return Err(format!("value step {} needs min or max", s.id));
                    }
                    StepKind::Action => {
                        let a = s.action.as_deref().unwrap_or("");
                        if !ACTIONS.contains(&a) {
                            return Err(format!("step {}: unknown action '{a}'", s.id));
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(d)
    }

    pub fn info(&self) -> ProcedureInfo {
        ProcedureInfo { id: self.id.clone(), name: self.name.clone(), version: self.version, applies_to: self.applies_to.clone() }
    }
}

pub fn load_procedures(dir: &Path) -> Result<Vec<ProcedureDef>, String> {
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("cannot read procedures in {}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "yaml"))
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|p| {
            let t = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
            ProcedureDef::parse(&t).map_err(|e| format!("{}: {e}", p.display()))
        })
        .collect()
}

/// Variables automatic checks can use. Stale or missing values are left out (= unknown).
pub fn vars_from(a: &AircraftState, links: &[LinkStatus]) -> Vars {
    let mut v = Vars::new();
    let mut num = |k: &str, x: Option<f32>, fresh: bool| {
        if let (Some(x), true) = (x, fresh) {
            v.insert(k.into(), Value::Num(x as f64));
        }
    };
    num("battery_pct", a.battery_pct, !a.battery.stale);
    num("battery_v", a.battery_v, !a.battery.stale);
    num("cell_spread_v", a.cell_spread_v, !a.battery.stale);
    num("hdop", a.hdop, !a.gps.stale);
    num("satellites", a.satellites.map(|s| s as f32), !a.gps.stale);
    num("alt_rel_m", a.alt_rel_m, !a.position.stale);
    num("distance_home_m", a.distance_home_m, !a.position.stale);
    v.insert("connected".into(), Value::Bool(a.connected));
    if !a.gps.stale
        && let Some(ok) = a.gps_fix_ok {
            v.insert("gps_fix_ok".into(), Value::Bool(ok));
        }
    if !a.heartbeat.stale {
        if let Some(armed) = a.armed {
            v.insert("armed".into(), Value::Bool(armed));
        }
        if let Some(m) = a.mode {
            v.insert("mode".into(), Value::Str(format!("{m:?}").to_lowercase()));
        }
    }
    if let Some(l) = a.landed {
        v.insert("on_ground".into(), Value::Bool(l == LandedState::OnGround));
        v.insert("in_air".into(), Value::Bool(matches!(l, LandedState::InAir | LandedState::Landing)));
    }
    v.insert("home_set".into(), Value::Bool(a.home.is_some()));
    if !a.health.stale && !a.sensors.is_empty() {
        if let Some(s) = a.sensors.iter().find(|s| s.name == "AHRS/EKF") {
            v.insert("ekf_ok".into(), Value::Bool(s.healthy));
        }
        v.insert("sensors_ok".into(), Value::Bool(a.sensors.iter().all(|s| s.healthy)));
    }
    if let Some(m) = &a.mission {
        v.insert("mission.uploaded".into(), Value::Bool(m.uploaded));
        v.insert("mission.verified".into(), Value::Bool(m.verified));
        v.insert("mission.validation_ok".into(), Value::Bool(m.validation_ok));
    }
    for l in links {
        let role = match l.role {
            LinkRole::Primary => "primary",
            LinkRole::Backup => "backup",
            LinkRole::External => continue,
        };
        let state = match l.state {
            LinkState::Up => "up",
            LinkState::Degraded => "degraded",
            LinkState::Down => "down",
            LinkState::Waiting => "waiting",
        };
        v.entry(format!("link.{role}.state")).or_insert(Value::Str(state.into()));
        if let Some(p) = l.loss_pct {
            v.entry(format!("link.{role}.loss_pct")).or_insert(Value::Num(p as f64));
        }
        if let Some(r) = l.latency_ms {
            v.entry(format!("link.{role}.rtt_ms")).or_insert(Value::Num(r as f64));
        }
    }
    v
}

/// Who did something: "pilot1 (pilot) at pilot-1".
#[derive(Debug, Clone)]
pub struct Who {
    pub username: String,
    pub roles: Vec<Role>,
    pub station: String,
}

impl Who {
    pub fn label(&self) -> String {
        let roles: Vec<String> = self.roles.iter().map(|r| format!("{r:?}").to_lowercase()).collect();
        format!("{} ({}) at {}", self.username, roles.join("+"), self.station)
    }
}

pub struct Run {
    pub def: ProcedureDef,
    pub record_id: String,
    pub mission_id: Option<String>,
    steps: Vec<StepState>,
    checks: Vec<Option<Expr>>,
    pub closed: bool,
    pub outcome: Option<MissionOutcome>,
}

fn done(s: &StepState) -> bool {
    matches!(s.status, StepStatus::Passed | StepStatus::Overridden)
}

impl Run {
    pub fn new(def: ProcedureDef, record_id: String, mission_id: Option<String>) -> Self {
        let mut steps = Vec::new();
        let mut checks = Vec::new();
        for p in &def.phases {
            for s in &p.steps {
                steps.push(StepState {
                    id: s.id.clone(),
                    phase: p.id.clone(),
                    kind: s.kind,
                    text: s.text.clone(),
                    role: s.role,
                    status: StepStatus::Pending,
                    live: None,
                    detail: None,
                    value: None,
                    unit: s.unit.clone(),
                    min: s.min,
                    max: s.max,
                    by: None,
                    at_utc_ms: None,
                    override_reason: None,
                });
                checks.push(s.check.as_deref().map(|c| expr::parse(c).expect("validated at load")));
            }
        }
        Self { def, record_id, mission_id, steps, checks, closed: false, outcome: None }
    }

    fn phase_index(&self, phase: &str) -> usize {
        self.def.phases.iter().position(|p| p.id == phase).expect("own phase")
    }

    fn phase_complete(&self, i: usize) -> bool {
        let id = &self.def.phases[i].id;
        self.steps.iter().filter(|s| &s.phase == id).all(done)
    }

    /// Every phase before `i` is complete.
    pub fn unlocked(&self, i: usize) -> bool {
        (0..i).all(|j| self.phase_complete(j))
    }

    fn find(&self, step: &str) -> Result<usize, String> {
        self.steps.iter().position(|s| s.id == step).ok_or_else(|| format!("unknown step {step}"))
    }

    pub fn step(&self, step: &str) -> Option<&StepState> {
        self.steps.iter().find(|s| s.id == step)
    }

    fn check_open(&self, i: usize) -> Result<(), String> {
        if self.closed {
            return Err("this record is closed".into());
        }
        let s = &self.steps[i];
        let pi = self.phase_index(&s.phase);
        if !self.unlocked(pi) {
            return Err(format!("finish the earlier phases before {}", self.def.phases[pi].name));
        }
        if done(s) {
            return Err("this step is already done".into());
        }
        Ok(())
    }

    /// Re-evaluate automatic steps in unlocked phases. Returns the steps that just passed
    /// (to store in the record).
    pub fn evaluate(&mut self, vars: &Vars, now_ms: u64) -> Vec<StepState> {
        let mut passed = Vec::new();
        if self.closed {
            return passed;
        }
        // One phase at a time, so a phase passing can unlock the next in the same tick.
        for pi in 0..self.def.phases.len() {
            if !self.unlocked(pi) {
                break;
            }
            let phase = self.def.phases[pi].id.clone();
            for i in 0..self.steps.len() {
                if self.steps[i].phase != phase || done(&self.steps[i]) {
                    continue;
                }
                let Some(e) = &self.checks[i] else { continue };
                let (status, detail) = e.eval(vars);
                let s = &mut self.steps[i];
                s.live = Some(status);
                s.detail = Some(detail);
                if status == CheckStatus::Pass {
                    s.status = StepStatus::Passed;
                    s.by = Some("core (automatic check)".into());
                    s.at_utc_ms = Some(now_ms);
                    passed.push(s.clone());
                }
            }
        }
        passed
    }

    /// Tick a manual step, enter a value, or record a sign-off or a finished action.
    pub fn complete(&mut self, step: &str, who: &Who, value: Option<f64>, detail: Option<String>, now_ms: u64) -> Result<StepState, String> {
        let i = self.find(step)?;
        self.check_open(i)?;
        let s = &self.steps[i];
        if !who.roles.contains(&s.role) {
            return Err(format!("this step is for the {:?} role", s.role).to_lowercase());
        }
        let mut status = StepStatus::Passed;
        match s.kind {
            StepKind::Auto => return Err("automatic checks complete themselves; override it if needed".into()),
            StepKind::Value => {
                let v = value.filter(|v| v.is_finite()).ok_or("enter a number")?;
                if s.min.is_some_and(|m| v < m) || s.max.is_some_and(|m| v > m) {
                    status = StepStatus::Failed;
                }
            }
            _ => {}
        }
        let s = &mut self.steps[i];
        s.status = status;
        s.value = value;
        s.by = Some(who.label());
        s.at_utc_ms = Some(now_ms);
        if let Some(d) = detail {
            s.detail = Some(d);
        } else if status == StepStatus::Failed {
            s.detail = Some(format!(
                "{} is outside {}–{} {}",
                value.unwrap_or_default(),
                s.min.map_or("–".into(), |m| m.to_string()),
                s.max.map_or("–".into(), |m| m.to_string()),
                s.unit.clone().unwrap_or_default()
            ));
        }
        Ok(s.clone())
    }

    /// Record a failed action attempt (e.g. upload refused) without completing the step.
    pub fn fail(&mut self, step: &str, detail: String) -> Option<StepState> {
        let i = self.find(step).ok()?;
        let s = &mut self.steps[i];
        if done(s) {
            return None;
        }
        s.status = StepStatus::Failed;
        s.detail = Some(detail);
        Some(s.clone())
    }

    /// Check an override is allowed now (used before asking for confirmation).
    pub fn can_override(&self, step: &str, who: &Who) -> Result<(), String> {
        let i = self.find(step)?;
        if !who.roles.contains(&self.def.override_role) {
            return Err(format!("only the {:?} role can override steps", self.def.override_role).to_lowercase());
        }
        // An automatic check that passed earlier is re-checked live at the launch gate, so it
        // stays overridable (e.g. the battery has since dropped below the limit).
        let s = &self.steps[i];
        if s.kind == StepKind::Auto && s.status == StepStatus::Passed && !self.closed {
            return Ok(());
        }
        self.check_open(i)
    }

    pub fn override_step(&mut self, step: &str, who: &Who, reason: &str, now_ms: u64) -> Result<StepState, String> {
        self.can_override(step, who)?;
        if reason.trim().len() < 3 {
            return Err("an override needs a reason".into());
        }
        let i = self.find(step)?;
        let s = &mut self.steps[i];
        s.status = StepStatus::Overridden;
        s.override_reason = Some(reason.trim().into());
        s.by = Some(who.label());
        s.at_utc_ms = Some(now_ms);
        Ok(s.clone())
    }

    /// May `command` (e.g. "arm", "takeoff") be sent now? Every phase that gates it must be
    /// unlocked, and each of its steps passed or overridden; automatic checks are evaluated
    /// again at this moment, so a value that has since dropped below its limit blocks launch.
    pub fn gate(&self, command: &str, vars: &Vars) -> Result<(), Text> {
        if self.closed {
            return Ok(());
        }
        for (pi, p) in self.def.phases.iter().enumerate() {
            if !p.gates.iter().any(|g| g == command) {
                continue;
            }
            if !self.unlocked(pi) {
                let first = (0..pi).find(|j| !self.phase_complete(*j)).map(|j| self.def.phases[j].name.clone()).unwrap_or_default();
                return Err(Text::new("launch gate: {phase} is not finished").var("phase", first));
            }
            for (i, s) in self.steps.iter().enumerate().filter(|(_, s)| s.phase == p.id) {
                if s.status == StepStatus::Overridden {
                    continue;
                }
                if let Some(e) = &self.checks[i] {
                    let (st, detail) = e.eval(vars);
                    if st != CheckStatus::Pass {
                        return Err(Text::new("launch gate: {step} ({detail})").var("step", s.text.as_str()).var("detail", detail));
                    }
                } else if !done(s) {
                    return Err(Text::new("launch gate: {step} is not done").var("step", s.text.as_str()));
                }
            }
        }
        Ok(())
    }

    pub fn close(&mut self, outcome: MissionOutcome, who: &Who) -> Result<(), String> {
        if self.closed {
            return Err("this record is already closed".into());
        }
        if !who.roles.contains(&self.def.override_role) {
            return Err(format!("only the {:?} role closes the record", self.def.override_role).to_lowercase());
        }
        self.closed = true;
        self.outcome = Some(outcome);
        Ok(())
    }

    pub fn steps(&self) -> &[StepState] {
        &self.steps
    }

    pub fn state(&self) -> RunState {
        let phases = self
            .def
            .phases
            .iter()
            .enumerate()
            .map(|(i, p)| PhaseState {
                id: p.id.clone(),
                name: p.name.clone(),
                steps: self.steps.iter().filter(|s| s.phase == p.id).cloned().collect(),
                complete: self.phase_complete(i),
                locked: !self.unlocked(i),
                gates: p.gates.clone(),
            })
            .collect();
        RunState {
            record_id: self.record_id.clone(),
            procedure_id: self.def.id.clone(),
            procedure_name: self.def.name.clone(),
            procedure_version: self.def.version,
            mission_id: self.mission_id.clone(),
            override_role: self.def.override_role,
            phases,
            closed: self.closed,
            outcome: self.outcome,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STANDARD: &str = include_str!("../../../config/procedures/standard.yaml");

    fn who(roles: &[Role]) -> Who {
        Who { username: "u".into(), roles: roles.to_vec(), station: "s".into() }
    }

    fn good_vars() -> Vars {
        let mut v = Vars::new();
        for (k, x) in [("battery_pct", 98.0), ("cell_spread_v", 0.01), ("satellites", 14.0), ("link.primary.loss_pct", 0.0)] {
            v.insert(k.into(), Value::Num(x));
        }
        for (k, b) in [("connected", true), ("gps_fix_ok", true), ("ekf_ok", true), ("home_set", true), ("mission.verified", true)] {
            v.insert(k.into(), Value::Bool(b));
        }
        v.insert("link.primary.state".into(), Value::Str("up".into()));
        v.insert("link.backup.state".into(), Value::Str("up".into()));
        v
    }

    fn run() -> Run {
        Run::new(ProcedureDef::parse(STANDARD).unwrap(), "R1".into(), None)
    }

    #[test]
    fn shipped_procedure_is_valid() {
        let d = ProcedureDef::parse(STANDARD).unwrap();
        assert_eq!(d.phases.len(), 7, "the plan's seven phases");
        assert_eq!(d.phases[3].gates, vec!["arm", "takeoff"]);
    }

    #[test]
    fn invalid_definitions_are_rejected() {
        assert!(ProcedureDef::parse(&STANDARD.replace("check: ekf_ok == true", "check: ekf_ok ==")).is_err());
        assert!(ProcedureDef::parse(&STANDARD.replace("action: upload_mission", "action: launch_rockets")).is_err());
        assert!(ProcedureDef::parse(&STANDARD.replace("id: props", "id: aircraft")).is_err());
    }

    #[test]
    fn phases_unlock_in_order_and_roles_are_enforced() {
        let mut r = run();
        let pilot = who(&[Role::Pilot]);
        // A later phase cannot be completed first.
        assert!(r.complete("camera", &who(&[Role::Payload]), None, None, 0).unwrap_err().contains("earlier phases"));
        // Wrong role.
        assert!(r.complete("wind", &pilot, Some(3.0), None, 0).is_err());
        r.complete("aircraft", &pilot, None, None, 1).unwrap();
        assert_eq!(r.step("aircraft").unwrap().status, StepStatus::Passed);
        assert!(r.step("aircraft").unwrap().by.as_deref().unwrap().contains("(pilot) at s"));
        assert!(r.complete("aircraft", &pilot, None, None, 2).is_err(), "no double completion");
    }

    #[test]
    fn values_out_of_range_fail_and_need_an_override() {
        let mut r = run();
        let cmdr = who(&[Role::Commander]);
        let s = r.complete("wind", &cmdr, Some(14.0), None, 0).unwrap();
        assert_eq!(s.status, StepStatus::Failed);
        assert!(s.detail.unwrap().contains("outside"));
        assert!(r.can_override("wind", &who(&[Role::Pilot])).is_err(), "pilots cannot override");
        assert!(r.override_step("wind", &cmdr, "", 1).is_err(), "reason required");
        let s = r.override_step("wind", &cmdr, "gusts only, steady 8 m/s", 1).unwrap();
        assert_eq!(s.status, StepStatus::Overridden);
        assert_eq!(s.override_reason.as_deref(), Some("gusts only, steady 8 m/s"));
    }

    #[test]
    fn automatic_checks_pass_from_telemetry_and_unknown_never_passes() {
        let mut r = run();
        assert!(r.evaluate(&Vars::new(), 0).is_empty());
        assert_eq!(r.step("battery_full").unwrap().live, Some(CheckStatus::Unknown));
        let passed = r.evaluate(&good_vars(), 5);
        assert_eq!(passed.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), vec!["battery_full"]);
        // Link checks are in a locked phase: not evaluated yet.
        assert_eq!(r.step("primary").unwrap().live, None);
    }

    fn finish_until_launch(r: &mut Run) {
        let (p, c, pl) = (who(&[Role::Pilot]), who(&[Role::Commander]), who(&[Role::Payload]));
        for s in ["aircraft", "props", "upload"] {
            r.complete(s, &p, None, None, 0).unwrap();
        }
        r.complete("battery_id", &p, Some(7.0), None, 0).unwrap();
        r.complete("wind", &c, Some(4.0), None, 0).unwrap();
        r.complete("airspace", &c, None, None, 0).unwrap();
        r.complete("go", &c, None, None, 0).unwrap();
        r.evaluate(&good_vars(), 0);
        r.complete("camera", &pl, None, None, 0).unwrap();
    }

    #[test]
    fn launch_gate_blocks_arm_until_ready() {
        let mut r = run();
        let v = good_vars();
        assert!(r.gate("arm", &v).unwrap_err().render().contains("Pre-flight is not finished"));
        finish_until_launch(&mut r);
        assert!(r.gate("arm", &v).unwrap_err().render().contains("Launch area clear"), "manual step still open");
        r.complete("clear", &who(&[Role::Pilot]), None, None, 0).unwrap();
        r.evaluate(&v, 0);
        assert!(r.gate("arm", &v).is_ok());
        assert!(r.gate("land", &v).is_ok(), "only gated commands are checked");
        // Battery drops after the checks passed: the gate re-evaluates and blocks.
        let mut low = v.clone();
        low.insert("battery_pct".into(), Value::Num(80.0));
        assert!(r.gate("takeoff", &low).unwrap_err().render().contains("Battery at 90%"));
        // A commander override lets it through, and is recorded.
        assert!(r.override_step("battery", &who(&[Role::Pilot]), "short hop", 0).is_err());
        let s = r.override_step("battery", &who(&[Role::Commander]), "short hop to the next field", 0).unwrap();
        assert_eq!(s.status, StepStatus::Overridden);
        assert!(r.gate("takeoff", &low).is_ok());
        // Manual steps that are done are not re-opened by an override.
        assert!(r.override_step("clear", &who(&[Role::Commander]), "again", 0).is_err());
    }

    #[test]
    fn closing_needs_the_override_role() {
        let mut r = run();
        assert!(r.close(MissionOutcome::Aborted, &who(&[Role::Pilot])).is_err());
        r.close(MissionOutcome::Aborted, &who(&[Role::Commander])).unwrap();
        assert!(r.state().closed);
        assert!(r.complete("aircraft", &who(&[Role::Pilot]), None, None, 0).is_err());
    }
}
