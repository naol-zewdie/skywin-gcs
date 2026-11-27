//! Skywin GCS core service.
//!
//! Owns the aircraft links and every safety rule; clients (pilot, payload, commander, viewer)
//! attach over a WebSocket. A crashed client never affects the aircraft link (NF-04).

pub mod config;
mod ws;

use anyhow::Context;
use config::Config;
use serde_json::json;
use skywin_alerts::AlertEngine;
use skywin_auth::{Sessions, UserStore};
use skywin_commands::authority::Authority;
use skywin_commands::policy::Tiers;
use skywin_commands::{Ack, CommandService, Notice};
use skywin_links::LinkManager;
use skywin_proto::api::{ServerMsg, Snapshot};
use skywin_recorder::{Actor, AuditLog, SessionRecorder};
use skywin_vehicle::{VehicleEvent, VehicleStore};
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
    pub connections: Mutex<std::collections::HashMap<String, usize>>,
    /// Latest snapshot, serialised once and shared by every client.
    pub snapshot: watch::Sender<Arc<str>>,
    pub alert_list: watch::Sender<Arc<str>>,
    pub notices: broadcast::Sender<Notice>,
    recorder: Mutex<Option<SessionRecorder>>,
}

impl App {
    pub fn audit(&self, kind: &str, actor: &Actor, aircraft: Option<u8>, detail: serde_json::Value) {
        if let Err(e) = self.audit.lock().unwrap().append(kind, actor, aircraft, detail) {
            tracing::error!(error = %e, "audit write failed");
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
        let msg = serde_json::to_string(&ServerMsg::Alerts { alerts, log }).expect("serialisable");
        self.snapshot_alerts_send(msg);
    }

    fn snapshot_alerts_send(&self, msg: String) {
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
}

/// A running core.
pub struct Core {
    pub addr: SocketAddr,
    pub app: Arc<App>,
}

/// Start everything: links, the frame loop, the 10 Hz state loop and the client server.
pub async fn start(cfg: Config, users: UserStore) -> anyhow::Result<Core> {
    std::fs::create_dir_all(&cfg.data_dir).with_context(|| format!("create {}", cfg.data_dir.display()))?;
    let tiers = Tiers::load(&cfg.tiers_file).map_err(anyhow::Error::msg)?;
    let audit = Arc::new(Mutex::new(AuditLog::open(&cfg.audit_path()).context("audit log")?));
    let (links, mut inbound) = LinkManager::start(cfg.links.clone(), cfg.link_timings.clone(), cfg.maintenance_mode);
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
    let app = Arc::new(App {
        alerts: Mutex::new(AlertEngine::new(cfg.alerts.clone())),
        cfg,
        links,
        vehicles,
        authority,
        audit,
        commands,
        users: Mutex::new(users),
        sessions: Mutex::new(Sessions::default()),
        connections: Mutex::new(std::collections::HashMap::new()),
        snapshot,
        alert_list,
        notices,
        recorder: Mutex::new(recorder),
    });
    app.audit(
        "core_start",
        &Actor::system(),
        None,
        json!({ "station": app.cfg.station_name, "links": app.cfg.links.iter().map(|l| &l.name).collect::<Vec<_>>(),
                "maintenance_mode": app.cfg.maintenance_mode }),
    );
    app.publish_alerts();

    // Frame loop: every received aircraft frame.
    {
        let app = app.clone();
        tokio::spawn(async move {
            while let Some(inb) = inbound.recv().await {
                if let Some(r) = app.recorder.lock().unwrap().as_mut() {
                    r.frame(skywin_proto::time::utc_us(), &inb.frame.raw);
                }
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

    // State loop: snapshots at 10 Hz, alert evaluation, authority grace periods.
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
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, router).await {
            tracing::error!(error = %e, "client server stopped");
        }
    });
    tracing::info!(%addr, station = %app.cfg.station_name, "skywin core listening");
    Ok(Core { addr, app })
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
            text: format!(
                "Command authority for {name} lapsed: {} at {} did not reconnect. PX4 keeps flying its mode.",
                lapsed.holder.username, lapsed.holder.station
            ),
        });
    }

    let links = app.links.status();
    let mut aircraft = app.vehicles.lock().unwrap().snapshot(now);
    {
        let auth = app.authority.lock().unwrap();
        for a in &mut aircraft {
            a.active_link = app.links.active_link(a.system_id);
            a.authority = auth.status(a.system_id, now);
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
    let snap = ServerMsg::Snapshot { snapshot: Snapshot { t_utc_ms: utc, aircraft, links } };
    app.snapshot.send_replace(serde_json::to_string(&snap).expect("serialisable").into());
}
