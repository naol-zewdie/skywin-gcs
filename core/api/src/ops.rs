//! Phase 2 requests: mission planning and upload (MD-01), guided procedures (PR-01..03) and
//! mission records (DP-01). Mission upload, sign-offs and closing a record need a tier 2
//! confirmation; overrides need tier 3 with a reason. The core checks roles, authority and
//! procedure order again when the confirmation arrives.

use crate::App;
use serde_json::json;
use skywin_auth::Session;
use skywin_commands::policy::{allowed, Action as Perm};
use skywin_commands::{Notice, NoticeTarget};
use skywin_missions::protocol;
use skywin_procedures::{Run, Who};
use skywin_proto::api::{ClientMsg, ConfirmRequest, MissionOutcome, Reply, Role, StepKind, Text};
use skywin_recorder::Actor;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub enum Action {
    Upload { aircraft: u8, mission_id: String, step: Option<String> },
    Signoff { aircraft: u8, step: String },
    Override { aircraft: u8, step: String },
    Close { aircraft: u8, outcome: MissionOutcome, reason: Option<String> },
}

pub struct Pending {
    session: String,
    tier: u8,
    action: Action,
    expires: Instant,
}

fn err(code: &str, message: impl Into<Text>) -> Reply {
    Reply::error(code, message)
}

fn ok(detail: impl Into<Text>) -> Reply {
    Reply::ok(Some(detail.into()))
}

pub fn who(s: &Session) -> Who {
    Who { username: s.username.clone(), roles: s.roles.clone(), station: s.station.clone() }
}

fn actor(s: &Session) -> Actor {
    Actor { username: s.username.clone(), roles: s.roles_label(), station: s.station.clone() }
}

fn new_id(prefix: &str) -> String {
    let mut b = [0u8; 3];
    getrandom::getrandom(&mut b).expect("OS random source");
    format!("{prefix}-{}-{}", skywin_recorder::utc_stamp(skywin_proto::time::utc_ms()), hex::encode(b))
}

fn ask(app: &App, s: &Session, tier: u8, action: Action, effect: Text, warning: Option<Text>) -> Reply {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).expect("OS random source");
    let token = hex::encode(b);
    let timeout = app.commands.tiers().confirm_timeout_ms;
    let mut pending = app.pending.lock().unwrap();
    let now = Instant::now();
    pending.retain(|_, p| p.expires > now);
    pending.insert(token.clone(), Pending { session: s.token.clone(), tier, action, expires: now + Duration::from_millis(timeout) });
    Reply::ConfirmRequired {
        confirm: Box::new(ConfirmRequest {
            token,
            tier,
            effect: effect.render(),
            warning: warning.as_ref().map(Text::render),
            effect_tr: effect,
            warning_tr: warning,
            reason_required: tier >= 3,
            expires_in_ms: timeout,
            hold_ms: if tier >= 3 { app.commands.tiers().hold_ms } else { 0 },
        }),
    }
}

/// The station may command this aircraft: flying role, authority held, aircraft connected.
fn may_command(app: &App, s: &Session, aircraft: u8) -> Result<(), Reply> {
    if !allowed(&s.roles, Perm::Plan) {
        return Err(err("not_permitted", Text::new("your role cannot change what the aircraft flies")));
    }
    if !app.authority.lock().unwrap().holds(aircraft, &s.station, &s.username) {
        return Err(err("no_authority", Text::new("take command authority for this aircraft first")));
    }
    match app.aircraft_state(aircraft) {
        Some(a) if a.connected => Ok(()),
        _ => Err(err("not_connected", Text::new("the aircraft is not connected"))),
    }
}

pub async fn handle(app: &Arc<App>, s: &Session, msg: ClientMsg) -> Reply {
    match msg {
        ClientMsg::ListTemplates { .. } => Reply::Templates {
            templates: app.missions.lock().unwrap().templates.iter().map(|t| t.info()).collect(),
            procedures: app.procedures.iter().map(|p| p.info()).collect(),
        },

        ClientMsg::PlanMission { aircraft, request, .. } => {
            if !allowed(&s.roles, Perm::Plan) {
                return err("not_permitted", Text::new("your role cannot plan missions"));
            }
            let Some(a) = app.aircraft_state(aircraft) else { return err("not_connected", Text::new("unknown aircraft")) };
            let battery = a.battery_pct.filter(|_| !a.battery.stale);
            let planned = app.missions.lock().unwrap().plan(aircraft, &request, &who(s).label(), a.home.as_ref(), battery);
            match planned {
                Ok((plan, validation)) => {
                    app.audit(
                        "mission_plan",
                        &actor(s),
                        Some(aircraft),
                        json!({ "mission_id": plan.id, "template": plan.template, "template_version": plan.template_version,
                                "items": plan.items.len(), "length_m": plan.length_m, "validation_ok": validation.ok }),
                    );
                    Reply::MissionPlanned { plan: Box::new(plan), validation }
                }
                Err(e) => err("plan", e),
            }
        }

        ClientMsg::UploadMission { aircraft, mission_id, .. } => upload_request(app, s, aircraft, mission_id, None),

        ClientMsg::StartProcedure { aircraft, procedure, mission_id, .. } => start(app, s, aircraft, &procedure, mission_id),

        ClientMsg::CompleteStep { aircraft, step, value, .. } => {
            let (kind, role, text, mission_id) = {
                let runs = app.runs.lock().unwrap();
                let Some(run) = runs.get(&aircraft).filter(|r| !r.closed) else { return err("no_procedure", Text::new("no procedure is running")) };
                let Some(st) = run.step(&step) else { return err("unknown_step", Text::new("unknown step")) };
                (st.kind, st.role, st.text.clone(), run.mission_id.clone())
            };
            if !s.roles.contains(&role) {
                return err("not_permitted", Text::new("this step is for the {role} role").var("role", format!("{role:?}").to_lowercase()));
            }
            match kind {
                StepKind::Action => match mission_id {
                    Some(m) => upload_request(app, s, aircraft, m, Some(step)),
                    None => err("no_mission", Text::new("this procedure was started without a mission to upload")),
                },
                StepKind::Signoff => {
                    let name = app.vehicles.lock().unwrap().name(aircraft);
                    ask(app, s, 2, Action::Signoff { aircraft, step }, Text::new("Sign off \"{step}\" for {name} as {user}.").var("step", text).var("name", name).var("user", s.display_name.as_str()), None)
                }
                StepKind::Auto => err("automatic", Text::new("automatic checks complete from telemetry; a commander can override them")),
                StepKind::Manual | StepKind::Value => {
                    let mut runs = app.runs.lock().unwrap();
                    let run = runs.get_mut(&aircraft).expect("checked above");
                    match run.complete(&step, &who(s), value, None, skywin_proto::time::utc_ms()) {
                        Ok(st) => {
                            app.save_step(&run.record_id, &st);
                            // `battery_id` names the battery flown: one cycle for it (DP-03).
                            if let (true, Some(v)) = (st.id == "battery_id" && st.status == skywin_proto::api::StepStatus::Passed, st.value) {
                                let _ = app.records.lock().unwrap().add_battery(&run.record_id, &format!("{v:.0}"));
                            }
                            app.audit("procedure_step", &actor(s), Some(aircraft), json!({ "record": run.record_id, "step": st.id, "status": st.status, "value": st.value }));
                            ok(Text::new("{step}: {status}").var("step", st.text.to_lowercase()).var("status", format!("{:?}", st.status).to_lowercase()))
                        }
                        Err(e) => err("step", e),
                    }
                }
            }
        }

        ClientMsg::OverrideStep { aircraft, step, .. } => {
            let runs = app.runs.lock().unwrap();
            let Some(run) = runs.get(&aircraft).filter(|r| !r.closed) else { return err("no_procedure", Text::new("no procedure is running")) };
            if let Err(e) = run.can_override(&step, &who(s)) {
                return err("override", e);
            }
            let text = run.step(&step).map(|st| st.text.clone()).unwrap_or_default();
            drop(runs);
            ask(
                app,
                s,
                3,
                Action::Override { aircraft, step },
                Text::new("Override \"{step}\" so the procedure can continue.").var("step", text),
                Some(Text::new("The step is marked overridden, in red, in the mission record and the post-flight summary.")),
            )
        }

        ClientMsg::CloseRecord { aircraft, outcome, reason, .. } => {
            let runs = app.runs.lock().unwrap();
            let Some(run) = runs.get(&aircraft).filter(|r| !r.closed) else { return err("no_procedure", Text::new("no procedure is running")) };
            if !s.roles.contains(&run.def.override_role) {
                return err("not_permitted", Text::new("only the {role} role closes the record").var("role", format!("{:?}", run.def.override_role).to_lowercase()));
            }
            let reason = reason.map(|r| r.trim().to_string()).filter(|r| !r.is_empty());
            if outcome != MissionOutcome::Completed && reason.as_ref().is_none_or(|r| r.len() < 3) {
                return err("reason_required", Text::new("say why the mission was partial or aborted"));
            }
            let pending_steps = run.steps().iter().filter(|st| st.status == skywin_proto::api::StepStatus::Pending).count();
            drop(runs);
            let name = app.vehicles.lock().unwrap().name(aircraft);
            ask(
                app,
                s,
                2,
                Action::Close { aircraft, outcome, reason },
                match outcome {
                    MissionOutcome::Completed => Text::new("Close the mission record for {name} as completed."),
                    MissionOutcome::Partial => Text::new("Close the mission record for {name} as partial."),
                    MissionOutcome::Aborted => Text::new("Close the mission record for {name} as aborted."),
                }
                .var("name", name),
                (pending_steps > 0).then(|| Text::new("{n} steps are still open; they stay open in the record.").var("n", pending_steps.to_string())),
            )
        }

        ClientMsg::ListRecords { .. } => match app.records.lock().unwrap().list() {
            Ok(records) => Reply::Records { records },
            Err(e) => err("records", e),
        },

        ClientMsg::GetRecord { record_id, .. } => match app.records.lock().unwrap().summary(&record_id) {
            Ok(record) => Reply::Record { record: Box::new(record) },
            Err(e) => err("records", e),
        },

        ClientMsg::GetFleet { .. } => fleet(app),

        ClientMsg::MaintenanceDone { aircraft, item, note, .. } => {
            if !maintainer(s) {
                return err("not_permitted", Text::new("commanders and administrators record maintenance"));
            }
            if !app.maintenance.aircraft.iter().any(|r| r.id == item) {
                return err("unknown_item", Text::new("unknown maintenance item"));
            }
            let note = note.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
            let t = skywin_proto::time::utc_ms();
            if let Err(e) = app.records.lock().unwrap().maintenance_done(&aircraft, &item, &who(s).label(), note.as_deref(), t) {
                return err("records", e);
            }
            app.audit("maintenance_done", &actor(s), None, json!({ "aircraft": aircraft, "item": item, "note": note }));
            fleet(app)
        }

        ClientMsg::SetInMaintenance { aircraft, in_maintenance, note, .. } => {
            if !maintainer(s) {
                return err("not_permitted", Text::new("commanders and administrators change maintenance status"));
            }
            let note = note.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
            if in_maintenance && note.is_none() {
                return err("reason_required", Text::new("say why the aircraft is out of service"));
            }
            let t = skywin_proto::time::utc_ms();
            if let Err(e) = app.records.lock().unwrap().set_in_maintenance(&aircraft, in_maintenance, note.as_deref(), &who(s).label(), t) {
                return err("records", e);
            }
            app.audit("maintenance_status", &actor(s), None, json!({ "aircraft": aircraft, "in_maintenance": in_maintenance, "note": note }));
            fleet(app)
        }

        _ => err("bad_request", Text::new("not a phase 2 request")),
    }
}

fn maintainer(s: &Session) -> bool {
    s.roles.iter().any(|r| matches!(r, Role::Commander | Role::Admin))
}

fn fleet(app: &App) -> Reply {
    let now = Instant::now();
    let (known, flying) = {
        let store = app.vehicles.lock().unwrap();
        let mut names: Vec<(Option<u8>, String)> = app.cfg.aircraft_names.iter().map(|(id, n)| (Some(*id), n.clone())).collect();
        let snapshot = store.snapshot(now);
        for a in &snapshot {
            if !names.iter().any(|(id, _)| *id == Some(a.system_id)) {
                names.push((Some(a.system_id), a.name.clone()));
            }
        }
        let flying: std::collections::HashSet<String> =
            snapshot.iter().filter(|a| a.connected && a.armed == Some(true)).map(|a| a.name.clone()).collect();
        (names, flying)
    };
    match app.records.lock().unwrap().fleet(&known, &app.maintenance, &flying) {
        Ok((aircraft, batteries)) => Reply::Fleet { aircraft, batteries, flightlens: app.cfg.flightlens.as_ref().map(|f| f.url.clone()) },
        Err(e) => err("records", e),
    }
}

fn upload_request(app: &Arc<App>, s: &Session, aircraft: u8, mission_id: String, step: Option<String>) -> Reply {
    if let Err(r) = may_command(app, s, aircraft) {
        return r;
    }
    let (plan, valid) = {
        let m = app.missions.lock().unwrap();
        let Some(p) = m.get(&mission_id).cloned() else { return err("unknown_mission", Text::new("plan the mission again")) };
        let valid = m.status(aircraft).filter(|st| st.plan_id == mission_id).is_none_or(|st| st.validation_ok);
        (p, valid)
    };
    if plan.aircraft != aircraft {
        return err("wrong_aircraft", Text::new("this mission was planned for another aircraft"));
    }
    if !valid {
        return err("invalid_mission", Text::new("the mission failed validation; fix it before uploading"));
    }
    let name = app.vehicles.lock().unwrap().name(aircraft);
    ask(
        app,
        s,
        2,
        Action::Upload { aircraft, mission_id, step },
        Text::new("Upload {mission} ({items} items, {length}, about {mins} min) to {name}, then read it back to check it. This replaces the mission on the aircraft.")
            .var("mission", plan.template_name.as_str())
            .var("items", plan.items.len().to_string())
            .var("length", format!("{:.1} km", plan.length_m / 1000.0))
            .var("mins", format!("{:.0}", plan.duration_s / 60.0))
            .var("name", name),
        None,
    )
}

fn start(app: &Arc<App>, s: &Session, aircraft: u8, procedure: &str, mission_id: Option<String>) -> Reply {
    if !allowed(&s.roles, Perm::Plan) {
        return err("not_permitted", Text::new("your role cannot start procedures"));
    }
    let Some(def) = app.procedures.iter().find(|p| p.id == procedure).cloned() else { return err("unknown_procedure", Text::new("unknown procedure")) };
    let plan = match &mission_id {
        Some(id) => match app.missions.lock().unwrap().get(id).cloned() {
            Some(p) if p.aircraft == aircraft => {
                if !def.applies_to.contains(&p.mission_type) {
                    return err("wrong_procedure", Text::new("{procedure} does not apply to {kind} missions").var("procedure", def.name.as_str()).var("kind", format!("{:?}", p.mission_type)));
                }
                Some(p)
            }
            Some(_) => return err("wrong_aircraft", Text::new("this mission was planned for another aircraft")),
            None => return err("unknown_mission", Text::new("plan the mission first")),
        },
        None => None,
    };
    let mut runs = app.runs.lock().unwrap();
    if runs.get(&aircraft).is_some_and(|r| !r.closed) {
        return err("busy", Text::new("close the current mission record before starting another"));
    }
    let record_id = new_id("R");
    let run = Run::new(def.clone(), record_id.clone(), mission_id.clone());
    let name = app.vehicles.lock().unwrap().name(aircraft);
    let tlog = app.session_dir().map(|d| d.join("telemetry.tlog").display().to_string());
    let created = app.records.lock().unwrap().create(
        &skywin_records::NewRecord {
            id: &record_id,
            aircraft,
            aircraft_name: &name,
            station: &app.cfg.station_name,
            procedure_id: &def.id,
            procedure_name: &def.name,
            procedure_version: def.version,
            mission: plan.as_ref(),
            tlog,
            started_utc_ms: skywin_proto::time::utc_ms(),
        },
        run.steps(),
    );
    if let Err(e) = created {
        return err("records", e);
    }
    let _ = app.records.lock().unwrap().add_crew(&record_id, &who(s).label());
    app.start_flight_log(&record_id, aircraft);
    runs.insert(aircraft, run);
    app.audit(
        "procedure_start",
        &actor(s),
        Some(aircraft),
        json!({ "record": record_id, "procedure": def.id, "version": def.version, "mission_id": mission_id }),
    );
    ok(Text::new("{procedure} started; record {id}").var("procedure", def.name.as_str()).var("id", record_id.as_str()))
}

/// Handle a confirmation if the token belongs to a mission/procedure action.
/// `None` means the token is not ours (it may be a flight command's).
pub async fn confirm(app: &Arc<App>, s: &Session, token: &str, reason: Option<String>) -> Option<Reply> {
    let p = {
        let mut pending = app.pending.lock().unwrap();
        let p = pending.remove(token)?;
        if p.session != s.token {
            pending.insert(token.to_string(), p);
            return Some(err("confirmation_expired", Text::new("unknown confirmation")));
        }
        if p.expires < Instant::now() {
            return Some(err("confirmation_expired", Text::new("the confirmation expired; ask again")));
        }
        let reason_ok = reason.as_deref().map(str::trim).is_some_and(|r| r.len() >= 3);
        if p.tier >= 3 && !reason_ok {
            pending.insert(token.to_string(), p);
            return Some(err("reason_required", Text::new("a reason is required for this action")));
        }
        p
    };
    let reason = reason.map(|r| r.trim().to_string()).filter(|r| !r.is_empty());
    let now = skywin_proto::time::utc_ms();
    Some(match p.action {
        Action::Upload { aircraft, mission_id, step } => upload(app, s, aircraft, &mission_id, step.as_deref()).await,
        Action::Signoff { aircraft, step } => {
            let mut runs = app.runs.lock().unwrap();
            let Some(run) = runs.get_mut(&aircraft) else { return Some(err("no_procedure", Text::new("no procedure is running"))) };
            match run.complete(&step, &who(s), None, Some("signed off with a tier 2 confirmation".into()), now) {
                Ok(st) => {
                    app.save_step(&run.record_id, &st);
                    app.audit("procedure_signoff", &actor(s), Some(aircraft), json!({ "record": run.record_id, "step": st.id }));
                    ok(Text::new("{step} signed off").var("step", st.text.as_str()))
                }
                Err(e) => err("step", e),
            }
        }
        Action::Override { aircraft, step } => {
            let mut runs = app.runs.lock().unwrap();
            let Some(run) = runs.get_mut(&aircraft) else { return Some(err("no_procedure", Text::new("no procedure is running"))) };
            let reason = reason.unwrap_or_default();
            match run.override_step(&step, &who(s), &reason, now) {
                Ok(st) => {
                    app.save_step(&run.record_id, &st);
                    let _ = app.records.lock().unwrap().event(&run.record_id, now, "override", &format!("{} overrode \"{}\": {reason}", s.username, st.text));
                    app.audit("procedure_override", &actor(s), Some(aircraft), json!({ "record": run.record_id, "step": st.id, "reason": reason }));
                    let _ = app.notices.send(Notice {
                        target: NoticeTarget::Role(Role::Pilot),
                        level: 2,
                        text: Text::new("{user} overrode \"{step}\": {reason}").var("user", s.username.as_str()).var("step", st.text.as_str()).var("reason", reason.as_str()),
                    });
                    ok(Text::new("{step} overridden").var("step", st.text.as_str()))
                }
                Err(e) => err("override", e),
            }
        }
        Action::Close { aircraft, outcome, reason } => {
            let mut runs = app.runs.lock().unwrap();
            let Some(run) = runs.get_mut(&aircraft) else { return Some(err("no_procedure", Text::new("no procedure is running"))) };
            if let Err(e) = run.close(outcome, &who(s)) {
                return Some(err("close", e));
            }
            app.finish_video(&run.record_id);
            let closed = app.records.lock().unwrap().close(&run.record_id, outcome, reason.as_deref(), &who(s).label(), now);
            if let Err(e) = closed {
                return Some(err("records", e));
            }
            app.audit("record_close", &actor(s), Some(aircraft), json!({ "record": run.record_id, "outcome": outcome, "reason": reason }));
            app.queue_flight_log(&run.record_id);
            ok(Text::new("record {id} closed; flight log queued for FlightLens").var("id", run.record_id.as_str()))
        }
    })
}

pub fn cancel(app: &App, s: &Session, token: &str) -> Option<Reply> {
    let mut pending = app.pending.lock().unwrap();
    match pending.get(token) {
        Some(p) if p.session == s.token => {
            pending.remove(token);
            Some(Reply::result(skywin_proto::api::CommandOutcome::Cancelled, Text::new("cancelled")))
        }
        Some(_) => Some(err("confirmation_expired", Text::new("unknown confirmation"))),
        None => None,
    }
}

/// Upload, read back, compare. Updates the mission status, the procedure step and the record.
async fn upload(app: &Arc<App>, s: &Session, aircraft: u8, mission_id: &str, step: Option<&str>) -> Reply {
    if let Err(r) = may_command(app, s, aircraft) {
        return r;
    }
    let Some(plan) = app.missions.lock().unwrap().get(mission_id).cloned() else { return err("unknown_mission", Text::new("plan the mission again")) };
    let lock = app.mission_locks.lock().unwrap().entry(aircraft).or_default().clone();
    let Ok(_guard) = lock.try_lock() else { return err("busy", Text::new("a mission transfer to this aircraft is already running")) };

    let started = Instant::now();
    let result: Result<String, String> = async {
        protocol::upload(&app.links, app.mission_tx.subscribe(), aircraft, &plan.items).await?;
        let back = protocol::download(&app.links, app.mission_tx.subscribe(), aircraft).await.map_err(|e| format!("uploaded, but read-back failed: {e}"))?;
        if back.len() != plan.items.len() {
            return Err(format!("read-back has {} items, the plan has {}", back.len(), plan.items.len()));
        }
        if let Some(i) = plan.items.iter().zip(&back).position(|(a, b)| !protocol::same(a, b)) {
            return Err(format!("read-back differs from the plan at item {i}"));
        }
        Ok(format!("{} items uploaded and verified in {:.1} s", plan.items.len(), started.elapsed().as_secs_f32()))
    }
    .await;

    let (uploaded, verified, detail) = match &result {
        Ok(d) => (true, true, d.clone()),
        Err(e) => (e.starts_with("uploaded") || e.starts_with("read-back"), false, e.clone()),
    };
    app.missions.lock().unwrap().set_result(aircraft, mission_id, uploaded, verified, detail.clone());
    app.audit(
        "mission_upload",
        &actor(s),
        Some(aircraft),
        json!({ "mission_id": mission_id, "items": plan.items.len(), "verified": verified, "detail": detail }),
    );

    let mut runs = app.runs.lock().unwrap();
    if let Some(run) = runs.get_mut(&aircraft).filter(|r| !r.closed) {
        let now = skywin_proto::time::utc_ms();
        let _ = app.records.lock().unwrap().event(&run.record_id, now, "command", &format!("{} at {}: mission upload — {detail}", s.username, s.station));
        if let Some(step) = step {
            let st = if verified { run.complete(step, &who(s), None, Some(detail.clone()), now).ok() } else { run.fail(step, detail.clone()) };
            if let Some(st) = st {
                app.save_step(&run.record_id, &st);
            }
        }
    }
    match result {
        Ok(d) => ok(d),
        Err(e) => err("upload", e),
    }
}
