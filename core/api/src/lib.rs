//! Skywin GCS core service.
//!
//! Owns the aircraft links and every safety rule; clients (pilot, payload, commander, viewer)
//! attach over a WebSocket. A crashed client never affects the aircraft link (NF-04).

pub mod config;
mod keys;
pub mod update;
pub mod maps;
mod ops;
pub use skywin_tls as tls;
pub mod export;
pub mod video;
/// Live video to browsers; shared with the operations server.
pub mod webrtc {
    pub use skywin_video::webrtc::*;
}
mod uplink;
mod ws;

use anyhow::Context;
use config::Config;
use serde_json::json;
use skywin_alerts::AlertEngine;
use skywin_auth::{Sessions, UserStore};
use skywin_commands::authority::Authority;
use skywin_commands::policy::Tiers;
use skywin_commands::{Ack, CommandHooks, CommandService, Notice, Requester};
use skywin_links::LinkManager;
use skywin_missions::Missions;
use skywin_procedures::{ProcedureDef, Run};
use skywin_proto::api::{AircraftState, CommandOutcome, FlightCommand, LandedState, ServerMsg, Snapshot};
use skywin_proto::MavMessage;
use skywin_records::Records;
use skywin_recorder::{Actor, AuditLog, SessionRecorder};
use skywin_vehicle::{VehicleEvent, VehicleStore};
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, watch};

pub struct App {
    pub cfg: Config,
    pub links: LinkManager,
    pub vehicles: Arc<Mutex<VehicleStore>>,
    pub authority: Arc<Mutex<Authority>>,
    pub audit: Arc<Mutex<AuditLog>>,
    pub commands: CommandService,
    pub alerts: Mutex<AlertEngine>,
    pub users: Mutex<UserStore>,
    pub sessions: Mutex<Sessions>,
    /// Open connections per session token. Authority enters its grace period only when the
    /// last connection of the holding session closes (a session may have several tabs).
    pub connections: Mutex<HashMap<String, usize>>,
    /// Latest snapshot, serialised once and shared by every client.
    pub snapshot: watch::Sender<Arc<str>>,
    pub alert_list: watch::Sender<Arc<str>>,
    pub notices: broadcast::Sender<Notice>,
    recorder: Mutex<Option<SessionRecorder>>,

    // Phase 2
    pub missions: Mutex<Missions>,
    pub procedures: Vec<ProcedureDef>,
    /// The guided procedure per aircraft (kept after closing until the next one starts).
    pub runs: Mutex<HashMap<u8, Run>>,
    pub records: Arc<Mutex<Records>>,

    // Phase 3
    /// Versioned PX4 parameter mappings (what-next engine).
    pub px4_maps: Vec<skywin_whatnext::Mapping>,
    /// Offline map areas installed on this station (NF-05).
    pub maps: Arc<skywin_maps::InstalledMaps>,
    pub maintenance: skywin_records::fleet::Rules,

    // Phase 4
    /// Points of interest, shared by every station.
    pub pois: Mutex<Vec<skywin_proto::api::Poi>>,
    /// Delivery to the operations server, shown in every snapshot (`None` = not configured).
    pub ops_status: Arc<Mutex<Option<skywin_proto::api::OpsSyncStatus>>>,
    /// Mission-protocol messages from aircraft, for upload and read-back.
    pub mission_tx: broadcast::Sender<(u8, MavMessage)>,
    /// One mission transfer at a time per aircraft.
    pub mission_locks: Mutex<HashMap<u8, Arc<tokio::sync::Mutex<()>>>>,
    /// Confirmations for mission/procedure actions (flight commands keep their own).
    pub pending: Mutex<HashMap<String, ops::Pending>>,
    /// Alerts already written into a record: (record, alert id, count).
    recorded_alerts: Mutex<HashSet<(String, u32, u32)>>,

    // Phase 5
    /// The payloads' video, at most one per aircraft.
    pub video: Vec<video::Video>,

    // Phase 6
    /// Held while the core runs: a second core on the same data, or an update install
    /// (`skywin-core update`), is refused until it stops.
    _lock: std::fs::File,
}

impl App {
    pub fn audit(&self, kind: &str, actor: &Actor, aircraft: Option<u8>, detail: serde_json::Value) {
        if let Err(e) = self.audit.lock().unwrap().append(kind, actor, aircraft, detail) {
            tracing::error!(error = %e, "audit write failed");
        }
    }

    /// The aircraft was seen signing with its pending key, which is now active (SE-03): into
    /// the audit log (key ids only) and the open mission record.
    pub fn signing_key_active(&self, p: &skywin_signing::Promoted) {
        tracing::info!(aircraft = p.aircraft, key = %p.key.id, "the aircraft signs with its new key; it is now the active key");
        self.audit(
            "signing",
            &Actor::system(),
            Some(p.aircraft),
            json!({ "event": "key_active", "key_id": p.key.id, "how": "seen on the aircraft", "reason": p.key.reason }),
        );
        let runs = self.runs.lock().unwrap();
        if let Some(run) = runs.get(&p.aircraft).filter(|r| !r.closed) {
            let _ = self.records.lock().unwrap().event(&run.record_id, skywin_proto::time::utc_ms(), "signing", &format!("signing key {} now active", p.key.id));
        }
    }

    pub fn record_event(&self, kind: &str, data: serde_json::Value) {
        if let Some(r) = self.recorder.lock().unwrap().as_mut() {
            r.event(kind, data);
        }
    }

    fn publish_alerts(&self) {
        let (alerts, log) = {
            let a = self.alerts.lock().unwrap();
            (a.alerts(), a.log())
        };
        // Alerts raised during an open procedure go into its mission record.
        {
            let runs = self.runs.lock().unwrap();
            let mut seen = self.recorded_alerts.lock().unwrap();
            for a in alerts.iter().filter(|a| a.level <= 3) {
                let Some(run) = a.aircraft.and_then(|id| runs.get(&id)).filter(|r| !r.closed) else { continue };
                if seen.insert((run.record_id.clone(), a.id, a.count)) {
                    let level = ["", "Critical", "Warning", "Caution"][a.level as usize];
                    let _ = self.records.lock().unwrap().event(&run.record_id, a.last_utc_ms, "alert", &format!("{level}: {}", a.title));
                }
            }
        }
        let msg = serde_json::to_string(&ServerMsg::Alerts { alerts, log }).expect("serialisable");
        self.alert_list.send_replace(msg.into());
    }

    /// A connection is now bound to this session.
    pub fn attach(&self, token: &str) {
        *self.connections.lock().unwrap().entry(token.to_string()).or_default() += 1;
    }

    /// A connection bound to this session went away. True if it was the last one.
    pub fn detach(&self, token: &str) -> bool {
        let mut c = self.connections.lock().unwrap();
        match c.get_mut(token) {
            Some(n) if *n > 1 => {
                *n -= 1;
                false
            }
            _ => {
                c.remove(token);
                true
            }
        }
    }

    pub fn session_dir(&self) -> Option<std::path::PathBuf> {
        self.recorder.lock().unwrap().as_ref().map(|r| r.dir.clone())
    }

    /// Start this record's own flight log (frames from one aircraft while the record is open).
    pub fn start_flight_log(&self, record: &str, aircraft: u8) {
        let path = self.cfg.data_dir.join("records").join(format!("{record}.tlog"));
        let started = self.recorder.lock().unwrap().as_mut().map(|r| r.start_flight_log(record, aircraft, &path));
        if let Some(Err(e)) = started {
            tracing::warn!(error = %e, record, "flight log not started");
        }
        // The payload's video goes into the same record (plan section 9: recording runs for
        // the whole procedure, from pre-flight to post-flight).
        if let Some(v) = self.video_for(aircraft)
            && let Some(file) = v.start_recording(&self.cfg.data_dir.join("records"), record, aircraft)
        {
            let _ = self.records.lock().unwrap().event(record, skywin_proto::time::utc_ms(), "video", &format!("video recording started: {file}"));
        }
    }

    /// Finish the record's flight log and queue it for FlightLens (DP-02).
    /// Stop the record's video recording and note it in the record. Call before closing the
    /// record: a closed record takes no more events.
    /// The replay export manifest is written then too, so the flight log is flushed first: the
    /// manifest reads its first frame's time.
    pub fn finish_video(&self, record: &str) {
        if self.video.is_empty() {
            return;
        }
        if let Some(r) = self.recorder.lock().unwrap().as_mut() {
            r.flush();
        }
        let tlog = self.cfg.data_dir.join("records").join(format!("{record}.tlog"));
        // Only the payload recording this record answers.
        for r in self.video.iter().filter_map(|v| v.stop_recording(record, Some(tlog.as_path()).filter(|p| p.exists()))) {
            let mut text = format!("video recorded: {} ({:.1} MB, {} bookmarks)", r.ts_path.display(), r.bytes as f64 / 1e6, r.bookmarks);
            if let Some(m) = r.manifest {
                text.push_str(&format!("; replay export: {}", m.display()));
            }
            let _ = self.records.lock().unwrap().event(record, skywin_proto::time::utc_ms(), "video", &text);
        }
    }

    pub fn queue_flight_log(&self, record: &str) {
        let log = self.recorder.lock().unwrap().as_mut().and_then(|r| r.finish_flight_log(record));
        if let Some(l) = log {
            let path = l.path.display().to_string();
            if let Err(e) = self.records.lock().unwrap().enqueue_log(record, &path, &l.sha256, l.size) {
                tracing::warn!(error = %e, record, "flight log not queued");
            }
        }
    }

    /// The payload carried by this aircraft, if this station receives its video.
    pub fn video_for(&self, aircraft: u8) -> Option<&video::Video> {
        self.video.iter().find(|v| v.cfg.aircraft == aircraft)
    }

    /// Current state of one aircraft, with mission and procedure filled in.
    pub fn aircraft_state(&self, id: u8) -> Option<AircraftState> {
        let now = Instant::now();
        let mut a = self.vehicles.lock().unwrap().snapshot(now).into_iter().find(|a| a.system_id == id)?;
        a.mission = self.missions.lock().unwrap().status(id).cloned();
        Some(a)
    }

    /// Write a step change to the open record (errors are logged, never fatal to flying).
    pub fn save_step(&self, record: &str, step: &skywin_proto::api::StepState) {
        if let Err(e) = self.records.lock().unwrap().save_step(record, step) {
            tracing::warn!(error = %e, record, step = %step.id, "record step not saved");
        }
    }
}

impl CommandHooks for App {
    fn gate(&self, aircraft: u8, command: &FlightCommand) -> Result<(), skywin_proto::api::Text> {
        let runs = self.runs.lock().unwrap();
        let Some(run) = runs.get(&aircraft).filter(|r| !r.closed) else { return Ok(()) };
        let Some(a) = self.aircraft_state(aircraft) else { return Ok(()) };
        let vars = skywin_procedures::vars_from(&a, &self.links.status());
        run.gate(command.name(), &vars)
    }

    fn result(&self, aircraft: u8, who: &Requester, command: &FlightCommand, outcome: CommandOutcome, detail: &str) {
        let runs = self.runs.lock().unwrap();
        let Some(run) = runs.get(&aircraft).filter(|r| !r.closed) else { return };
        let text = format!(
            "{} at {}: {} — {} ({detail})",
            who.username,
            who.station,
            command.name().replace('_', " "),
            format!("{outcome:?}").to_lowercase()
        );
        let records = self.records.lock().unwrap();
        let _ = records.event(&run.record_id, skywin_proto::time::utc_ms(), "command", &text);
        let _ = records.add_crew(&run.record_id, &format!("{} ({}) at {}", who.username, who.actor().roles, who.station));
    }
}

/// A running core.
pub struct Core {
    pub addr: SocketAddr,
    pub app: Arc<App>,
}

/// The core's lock file in its data folder.
pub fn core_lock_path(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("core.lock")
}

pub(crate) fn take_core_lock(data_dir: &std::path::Path) -> anyhow::Result<std::fs::File> {
    let path = core_lock_path(data_dir);
    let f = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(&path).with_context(|| format!("open {}", path.display()))?;
    if f.try_lock().is_err() {
        anyhow::bail!("another core is running with the data folder {}: stop it first", data_dir.display());
    }
    Ok(f)
}

/// Start everything: links, the frame loop, the 10 Hz state loop and the client server.
pub async fn start(cfg: Config, users: UserStore) -> anyhow::Result<Core> {
    cfg.validate()?;
    // Load the certificate before anything else starts, so a bad one stops the core at once.
    let tls_cfg = match &cfg.tls {
        Some(t) => Some((tls::server_config(&t.cert, &t.key)?, tls::fingerprint(&t.cert)?)),
        None => None,
    };
    std::fs::create_dir_all(&cfg.data_dir).with_context(|| format!("create {}", cfg.data_dir.display()))?;
    let lock = take_core_lock(&cfg.data_dir)?;
    let tiers = Tiers::load(&cfg.tiers_file).map_err(anyhow::Error::msg)?;
    let templates = skywin_missions::load_templates(&cfg.templates_dir).map_err(anyhow::Error::msg)?;
    let procedures = skywin_procedures::load_procedures(&cfg.procedures_dir).map_err(anyhow::Error::msg)?;
    let records = Arc::new(Mutex::new(Records::open(&cfg.data_dir.join("records.db")).map_err(anyhow::Error::msg)?));
    let px4_maps = skywin_whatnext::load_mappings(&cfg.px4_params_dir).map_err(anyhow::Error::msg)?;
    let maintenance = skywin_records::fleet::load_rules(&cfg.maintenance_file).map_err(anyhow::Error::msg)?;
    let audit = Arc::new(Mutex::new(AuditLog::open(&cfg.audit_path()).context("audit log")?));
    let signer = match cfg.open_signing_keys().context("signing keys")? {
        Some(store) => {
            tracing::info!(aircraft = ?store.aircraft(), "MAVLink signing on");
            Some(Arc::new(skywin_signing::Signer::new(store)))
        }
        None => None,
    };
    let (links, mut inbound) = LinkManager::start(cfg.links.clone(), cfg.link_timings.clone(), cfg.maintenance_mode, signer);
    let vehicles = Arc::new(Mutex::new(VehicleStore::new(cfg.stale_after.clone(), cfg.aircraft_names.clone())));
    let authority = Arc::new(Mutex::new(Authority::new(Duration::from_secs(cfg.authority_grace_s))));
    let commands = CommandService::new(vehicles.clone(), authority.clone(), audit.clone(), links.clone(), tiers);
    let recorder = if cfg.record_sessions {
        Some(SessionRecorder::start(&cfg.data_dir.join("sessions")).context("session recorder")?)
    } else {
        None
    };
    let (snapshot, _) = watch::channel::<Arc<str>>(Arc::from(""));
    let (alert_list, _) = watch::channel::<Arc<str>>(Arc::from(""));
    let (notices, _) = broadcast::channel(64);
    let (mission_tx, _) = broadcast::channel(256);
    let mut video = Vec::with_capacity(cfg.video.len());
    for v in cfg.video.clone() {
        video.push(video::Video::start(v).await?);
    }
    let (maps, ground) = maps::load(&cfg).await.context("offline maps")?;
    let app = Arc::new(App {
        _lock: lock,
        maps,
        alerts: Mutex::new(AlertEngine::new(cfg.alerts.clone())),
        missions: Mutex::new(Missions::new(templates, cfg.mission_limits.clone()).with_ground(Box::new(ground))),
        cfg,
        links,
        vehicles,
        authority,
        audit,
        commands,
        users: Mutex::new(users),
        sessions: Mutex::new(Sessions::default()),
        connections: Mutex::new(HashMap::new()),
        snapshot,
        alert_list,
        notices,
        recorder: Mutex::new(recorder),
        procedures,
        runs: Mutex::new(HashMap::new()),
        records: records.clone(),
        px4_maps,
        maintenance,
        pois: Mutex::new(Vec::new()),
        ops_status: Arc::new(Mutex::new(None)),
        mission_tx,
        mission_locks: Mutex::new(HashMap::new()),
        pending: Mutex::new(HashMap::new()),
        recorded_alerts: Mutex::new(HashSet::new()),
        video,
    });
    let hooks: std::sync::Weak<dyn CommandHooks> = Arc::downgrade(&app) as std::sync::Weak<dyn CommandHooks>;
    app.commands.set_hooks(hooks);
    app.audit(
        "core_start",
        &Actor::system(),
        None,
        json!({ "station": app.cfg.station_name, "links": app.cfg.links.iter().map(|l| &l.name).collect::<Vec<_>>(),
                "maintenance_mode": app.cfg.maintenance_mode,
                "procedures": app.procedures.iter().map(|p| format!("{} v{}", p.id, p.version)).collect::<Vec<_>>() }),
    );
    app.publish_alerts();

    // Sync agent: queued flight logs to FlightLens, verdicts back into records (DP-02).
    tokio::spawn(skywin_sync::Agent::new(records.clone(), app.cfg.flightlens.clone()).run());

    // Operations server: closed records, analyses, flight logs and the audit log, whenever it
    // is reachable (phase 4). A bad configuration stops the core at start, not mid-flight.
    if let Some(ops) = app.cfg.ops_server.clone() {
        // The live feed for remote viewers rides on the same server, key and TLS settings.
        let live = skywin_sync::ops::LiveLink::new(&ops, &app.cfg.station_name)?;
        let agent = skywin_sync::ops::OpsAgent::new(records, app.cfg.audit_path(), &app.cfg.station_name, ops, app.ops_status.clone())?;
        tokio::spawn(agent.run());
        uplink::spawn(app.clone(), live);
    }

    // Parameter reader: the failsafe parameters and PX4 version the what-next engine needs.
    // These are read-only queries; they never change anything on the aircraft.
    {
        let app = app.clone();
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_secs(3));
            loop {
                iv.tick().await;
                request_params(&app);
            }
        });
    }

    // Frame loop: every received aircraft frame.
    {
        let app = app.clone();
        tokio::spawn(async move {
            while let Some(inb) = inbound.recv().await {
                if let Some(p) = &inb.promoted {
                    app.signing_key_active(p);
                }
                if let Some(r) = app.recorder.lock().unwrap().as_mut() {
                    r.frame(skywin_proto::time::utc_us(), inb.frame.system_id, &inb.frame.raw);
                }
                route_mission(&app, &inb.frame);
                let events = app.vehicles.lock().unwrap().apply(&inb);
                if events.is_empty() {
                    continue;
                }
                let now = skywin_proto::time::utc_ms();
                for ev in &events {
                    if let VehicleEvent::CommandAck { system_id, command, result } = ev {
                        app.commands.publish_ack(Ack { system_id: *system_id, command: *command, result: *result });
                        continue;
                    }
                    if let VehicleEvent::LandedChanged { system_id, state } = ev {
                        let runs = app.runs.lock().unwrap();
                        if let Some(run) = runs.get(system_id).filter(|r| !r.closed) {
                            let records = app.records.lock().unwrap();
                            let _ = match state {
                                LandedState::InAir => records.set_takeoff(&run.record_id, now),
                                LandedState::OnGround => records.set_landing(&run.record_id, now),
                                _ => Ok(()),
                            };
                        }
                    }
                    let name = app.vehicles.lock().unwrap().name(event_system(ev));
                    app.alerts.lock().unwrap().on_event(now, ev, &name);
                    app.record_event("vehicle", json!(format!("{ev:?}")));
                }
                if app.alerts.lock().unwrap().take_changed() {
                    app.publish_alerts();
                }
            }
        });
    }

    // State loop: snapshots at 10 Hz, alert evaluation, procedures, authority grace periods.
    {
        let app = app.clone();
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_millis(100));
            iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut last_flush = Instant::now();
            loop {
                iv.tick().await;
                state_tick(&app);
                if last_flush.elapsed() > Duration::from_secs(1) {
                    if let Some(r) = app.recorder.lock().unwrap().as_mut() {
                        r.flush();
                    }
                    last_flush = Instant::now();
                }
            }
        });
    }

    let listener = tokio::net::TcpListener::bind(&app.cfg.listen)
        .await
        .with_context(|| format!("listen on {}", app.cfg.listen))?;
    let addr = listener.local_addr()?;
    let router = ws::router(app.clone());
    match tls_cfg {
        Some((server_cfg, fingerprint)) => {
            let listener = tls::TlsListener::new(listener, server_cfg)?;
            tracing::info!(%fingerprint, "TLS on: stations connect with https:// and wss://");
            tokio::spawn(async move {
                if let Err(e) = axum::serve(listener, router).await {
                    tracing::error!(error = %e, "client server stopped");
                }
            });
        }
        None => {
            tokio::spawn(async move {
                if let Err(e) = axum::serve(listener, router).await {
                    tracing::error!(error = %e, "client server stopped");
                }
            });
        }
    }
    tracing::info!(%addr, station = %app.cfg.station_name, tls = app.cfg.tls.is_some(), "skywin core listening");
    Ok(Core { addr, app })
}

#[allow(deprecated)] // PX4 may still use MISSION_REQUEST.
fn route_mission(app: &App, f: &skywin_proto::codec::Frame) {
    let Some(m) = &f.msg else { return };
    match m {
        MavMessage::MISSION_CURRENT(c) => app.missions.lock().unwrap().set_current(f.system_id, c.seq),
        MavMessage::MISSION_COUNT(_)
        | MavMessage::MISSION_ITEM_INT(_)
        | MavMessage::MISSION_REQUEST_INT(_)
        | MavMessage::MISSION_REQUEST(_)
        | MavMessage::MISSION_ACK(_) => {
            let _ = app.mission_tx.send((f.system_id, m.clone()));
        }
        _ => {}
    }
}

/// PX4's signing parameter: 0 off, 1 on except over USB, 2 always.
const SIGN_PARAM: &str = "MAV_SIGN_CFG";

fn request_params(app: &App) {
    use skywin_proto::mavlink::dialects::common::*;
    let wanted: Vec<String> = {
        let mut w: Vec<String> = app.px4_maps.iter().flat_map(|m| m.param_names()).collect();
        // Whether the aircraft enforces signing (SE-03).
        if app.links.signer().is_some() {
            w.push(SIGN_PARAM.into());
        }
        w.sort();
        w.dedup();
        w
    };
    let now = Instant::now();
    let todo: Vec<(u8, bool, Vec<String>)> = {
        let store = app.vehicles.lock().unwrap();
        store
            .snapshot(now)
            .iter()
            .filter(|a| a.connected)
            .filter_map(|a| {
                let v = store.get(a.system_id)?;
                let missing: Vec<String> = wanted.iter().filter(|n| !v.params.contains_key(*n)).cloned().collect();
                Some((a.system_id, v.flight_sw_version.is_none(), missing))
            })
            .collect()
    };
    for (sys, need_version, missing) in todo {
        if need_version {
            let m = MavMessage::COMMAND_LONG(COMMAND_LONG_DATA {
                param1: 148.0, // AUTOPILOT_VERSION
                command: MavCmd::MAV_CMD_REQUEST_MESSAGE,
                target_system: sys,
                target_component: 1,
                ..Default::default()
            });
            app.links.send_to(sys, &m);
        }
        for name in missing {
            let m = MavMessage::PARAM_REQUEST_READ(PARAM_REQUEST_READ_DATA {
                param_index: -1,
                target_system: sys,
                target_component: 1,
                param_id: name.as_str().into(),
            });
            app.links.send_to(sys, &m);
        }
    }
}

fn event_system(ev: &VehicleEvent) -> u8 {
    match ev {
        VehicleEvent::Discovered { system_id }
        | VehicleEvent::ModeChanged { system_id, .. }
        | VehicleEvent::ArmedChanged { system_id, .. }
        | VehicleEvent::LandedChanged { system_id, .. }
        | VehicleEvent::StatusText { system_id, .. }
        | VehicleEvent::CommandAck { system_id, .. } => *system_id,
    }
}

fn state_tick(app: &App) {
    let now = Instant::now();
    let utc = skywin_proto::time::utc_ms();

    // Camera authority lapses silently after the grace period (not flight-critical).
    app.commands.payload_authority.lock().unwrap().expire(now);
    for lapsed in app.authority.lock().unwrap().expire(now) {
        let name = app.vehicles.lock().unwrap().name(lapsed.aircraft);
        app.audit(
            "authority",
            &Actor::system(),
            Some(lapsed.aircraft),
            json!({ "request": "lapse", "previous_holder": format!("{} at {}", lapsed.holder.username, lapsed.holder.station),
                    "detail": "holder disconnected longer than the grace period" }),
        );
        let _ = app.notices.send(Notice {
            target: skywin_commands::NoticeTarget::Role(skywin_proto::api::Role::Commander),
            level: 1,
            text: skywin_proto::api::Text::new("Command authority for {name} lapsed: {user} at {station} did not reconnect. PX4 keeps flying its mode.")
                .var("name", name.as_str())
                .var("user", lapsed.holder.username.as_str())
                .var("station", lapsed.holder.station.as_str()),
        });
    }

    let links = app.links.status();
    let mut aircraft = app.vehicles.lock().unwrap().snapshot(now);
    {
        let auth = app.authority.lock().unwrap();
        let payload = app.commands.payload_authority.lock().unwrap();
        let missions = app.missions.lock().unwrap();
        for a in &mut aircraft {
            a.active_link = app.links.active_link(a.system_id);
            a.authority = auth.status(a.system_id, now);
            a.payload_authority = payload.status(a.system_id, now);
            a.mission = missions.status_with_progress(a);
        }
    }
    // What happens next, from the aircraft's own failsafe parameters (UI-02).
    {
        let store = app.vehicles.lock().unwrap();
        for a in &mut aircraft {
            if let Some(v) = store.get(a.system_id) {
                a.what_next = skywin_whatnext::evaluate(&app.px4_maps, a.autopilot_version.as_deref(), &v.params, a);
                a.time_on_station_s = skywin_whatnext::time_on_station_s(&app.px4_maps, a.autopilot_version.as_deref(), &v.params, a);
                if let Some(s) = app.links.signer() {
                    let mut st = s.state(a.system_id, now);
                    st.enforce = v.params.get(SIGN_PARAM).filter(|p| (0.0..=255.0).contains(*p)).map(|p| *p as u8);
                    a.signing = Some(st);
                }
            }
        }
    }
    // Automatic procedure checks, from the same state the operator sees.
    {
        let mut runs = app.runs.lock().unwrap();
        for a in &mut aircraft {
            if let Some(run) = runs.get_mut(&a.system_id) {
                let vars = skywin_procedures::vars_from(a, &links);
                for step in run.evaluate(&vars, utc) {
                    app.save_step(&run.record_id, &step);
                }
                a.run = Some(run.state());
            }
        }
    }
    // The payload's video: link status, footprint and frame centre.
    for a in aircraft.iter_mut() {
        if let Some(v) = app.video_for(a.system_id) {
            a.video = Some(v.state(a, utc));
        }
    }
    {
        let mut alerts = app.alerts.lock().unwrap();
        alerts.evaluate(utc, &aircraft, &links);
        if alerts.take_changed() {
            drop(alerts);
            app.publish_alerts();
        }
    }
    let pois = app.pois.lock().unwrap().clone();
    let snap = ServerMsg::Snapshot { snapshot: Snapshot { t_utc_ms: utc, aircraft, links, pois, ops_sync: app.ops_status.lock().unwrap().clone() } };
    app.snapshot.send_replace(serde_json::to_string(&snap).expect("serialisable").into());
}
