//! Client connections: WebSocket at /ws, health at /api/health, the pilot station at /.
//!
//! Each connection has a reader (requests), a writer (replies, snapshots, alerts, notices) and
//! one task per command so a slow COMMAND_ACK never stalls the 10 Hz snapshot stream.

use crate::App;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use skywin_auth::Session;
use skywin_commands::policy::{allowed, Action};
use skywin_commands::{NoticeTarget, Requester};
use skywin_proto::api::{ClientMsg, Reply, ServerMsg};
use skywin_recorder::Actor;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::mpsc;
use tower_http::services::{ServeDir, ServeFile};

pub fn router(app: Arc<App>) -> Router {
    let mut r = Router::new()
        .route("/ws", get(upgrade))
        .route("/api/health", get(health))
        .with_state(app.clone());
    if let Some(dir) = &app.cfg.static_dir
        && dir.join("index.html").exists() {
            r = r.fallback_service(ServeDir::new(dir).fallback(ServeFile::new(dir.join("index.html"))));
        }
    r
}

async fn health(State(app): State<Arc<App>>) -> impl IntoResponse {
    let links = app.links.status();
    Json(json!({
        "status": "ok",
        "core_version": skywin_proto::CORE_VERSION,
        "schema_version": skywin_proto::SCHEMA_VERSION,
        "station": app.cfg.station_name,
        "links": links.iter().map(|l| json!({"name": l.name, "state": l.state})).collect::<Vec<_>>(),
    }))
}

async fn upgrade(ws: WebSocketUpgrade, State(app): State<Arc<App>>) -> impl IntoResponse {
    ws.max_message_size(64 * 1024).on_upgrade(move |socket| connection(socket, app))
}

fn actor(s: &Session) -> Actor {
    Actor { username: s.username.clone(), roles: s.roles_label(), station: s.station.clone() }
}

fn requester(s: &Session) -> Requester {
    Requester { session: s.token.clone(), username: s.username.clone(), roles: s.roles.clone(), station: s.station.clone() }
}

fn send(out: &mpsc::UnboundedSender<String>, msg: &ServerMsg) {
    let _ = out.send(serde_json::to_string(msg).expect("serialisable"));
}

fn reply(out: &mpsc::UnboundedSender<String>, req_id: u32, reply: Reply) {
    send(out, &ServerMsg::Reply { req_id, reply });
}

fn error(code: &str, message: &str) -> Reply {
    Reply::Error { code: code.into(), message: message.into() }
}

async fn connection(socket: WebSocket, app: Arc<App>) {
    let (mut sink, mut stream) = socket.split();
    let (out, mut out_rx) = mpsc::unbounded_channel::<String>();
    let session: Arc<Mutex<Option<Session>>> = Arc::default();

    send(
        &out,
        &ServerMsg::Hello {
            schema_version: skywin_proto::SCHEMA_VERSION,
            core_version: skywin_proto::CORE_VERSION.into(),
            station_name: app.cfg.station_name.clone(),
        },
    );

    // Writer: replies + snapshots + alerts + notices (the last three only after login).
    let writer = {
        let app = app.clone();
        let session = session.clone();
        tokio::spawn(async move {
            let mut snap = app.snapshot.subscribe();
            let mut alerts = app.alert_list.subscribe();
            let mut notices = app.notices.subscribe();
            let logged_in = |s: &Arc<Mutex<Option<Session>>>| s.lock().unwrap().clone();
            loop {
                let text: String = tokio::select! {
                    m = out_rx.recv() => match m { Some(m) => m, None => break },
                    r = snap.changed() => {
                        if r.is_err() { break }
                        if logged_in(&session).is_none() { continue }
                        snap.borrow_and_update().to_string()
                    }
                    r = alerts.changed() => {
                        if r.is_err() { break }
                        if logged_in(&session).is_none() { continue }
                        alerts.borrow_and_update().to_string()
                    }
                    n = notices.recv() => {
                        let Ok(n) = n else { continue };
                        let Some(s) = logged_in(&session) else { continue };
                        let mine = match &n.target {
                            NoticeTarget::Session(t) => *t == s.token,
                            NoticeTarget::Role(r) => s.has(*r),
                        };
                        if !mine { continue }
                        serde_json::to_string(&ServerMsg::Notice { level: n.level, text: n.text }).expect("serialisable")
                    }
                };
                if sink.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }
        })
    };

    while let Some(Ok(msg)) = stream.next().await {
        let text = match msg {
            Message::Text(t) => t.to_string(),
            Message::Close(_) => break,
            _ => continue,
        };
        let req: ClientMsg = match serde_json::from_str(&text) {
            Ok(r) => r,
            Err(e) => {
                // Unknown request shape: answer if we can find an id, never act on it.
                let id = serde_json::from_str::<serde_json::Value>(&text)
                    .ok()
                    .and_then(|v| v.get("req_id").and_then(|i| i.as_u64()))
                    .unwrap_or(0) as u32;
                reply(&out, id, error("bad_request", &format!("not a valid request: {e}")));
                continue;
            }
        };
        handle(&app, &session, &out, req).await;
    }

    // Connection gone. Authority enters its grace period; the session stays valid for resume.
    let gone = session.lock().unwrap().take();
    if let Some(s) = gone {
        if app.detach(&s.token) {
            app.authority.lock().unwrap().disconnected(&s.token, Instant::now());
        }
        app.record_event("client_disconnected", json!({ "user": s.username, "station": s.station }));
    }
    writer.abort();
}

async fn handle(app: &Arc<App>, session: &Arc<Mutex<Option<Session>>>, out: &mpsc::UnboundedSender<String>, req: ClientMsg) {
    let id = req.req_id();
    let current = session.lock().unwrap().clone();
    match req {
        ClientMsg::Ping { .. } => reply(out, id, Reply::Ok { detail: None }),

        ClientMsg::Login { username, password, station, .. } => {
            if !skywin_auth::valid_station(&station) {
                return reply(out, id, error("bad_station", "station names are 1-32 letters, digits, '-' or '_'"));
            }
            let (app, out, session) = (app.clone(), out.clone(), session.clone());
            // Password hashing is slow by design; keep it off the async workers.
            tokio::task::spawn_blocking(move || {
                let user = app.users.lock().unwrap().verify(&username, &password).cloned();
                let attempt = Actor { username: username.clone(), roles: String::new(), station: station.clone() };
                match user {
                    Some(u) => {
                        let s = app.sessions.lock().unwrap().create(&u, &station);
                        app.authority.lock().unwrap().reconnected(&s.station, &s.username, &s.token);
                        app.audit("login", &actor(&s), None, json!({}));
                        reply(&out, id, Reply::LoggedIn { session: s.info() });
                        app.attach(&s.token);
                        if let Some(old) = session.lock().unwrap().replace(s) {
                            app.detach(&old.token);
                        }
                        // Push the current state at once instead of waiting for the next tick.
                        let _ = out.send(app.alert_list.borrow().to_string());
                    }
                    None => {
                        app.audit("login_failed", &attempt, None, json!({}));
                        reply(&out, id, error("bad_credentials", "wrong username or password"));
                    }
                }
            });
        }

        ClientMsg::Resume { token, .. } => {
            let s = app.sessions.lock().unwrap().get(&token).cloned();
            match s {
                Some(s) => {
                    app.authority.lock().unwrap().reconnected(&s.station, &s.username, &s.token);
                    app.audit("resume", &actor(&s), None, json!({}));
                    reply(out, id, Reply::LoggedIn { session: s.info() });
                    app.attach(&s.token);
                    if let Some(old) = session.lock().unwrap().replace(s) {
                        app.detach(&old.token);
                    }
                    let _ = out.send(app.alert_list.borrow().to_string());
                }
                None => reply(out, id, error("session_expired", "please log in again")),
            }
        }

        _ if current.is_none() => reply(out, id, error("not_logged_in", "log in first")),

        ClientMsg::Logout { .. } => {
            let s = current.expect("checked");
            app.sessions.lock().unwrap().remove(&s.token);
            app.detach(&s.token);
            app.authority.lock().unwrap().disconnected(&s.token, Instant::now());
            app.audit("logout", &actor(&s), None, json!({}));
            *session.lock().unwrap() = None;
            reply(out, id, Reply::Ok { detail: None });
        }

        ClientMsg::Command { aircraft, command, .. } => {
            let s = current.expect("checked");
            let (app, out) = (app.clone(), out.clone());
            tokio::spawn(async move {
                let o = app.commands.command(&requester(&s), aircraft, command.clone()).await;
                app.record_event("command", json!({ "user": s.username, "station": s.station, "aircraft": aircraft, "command": command, "reply": o.reply }));
                for n in o.notices {
                    let _ = app.notices.send(n);
                }
                reply(&out, id, o.reply);
            });
        }

        ClientMsg::Authority { aircraft, action, .. } => {
            let s = current.expect("checked");
            let (app, out) = (app.clone(), out.clone());
            tokio::spawn(async move {
                let o = app.commands.authority_action(&requester(&s), aircraft, action).await;
                for n in o.notices {
                    let _ = app.notices.send(n);
                }
                reply(&out, id, o.reply);
            });
        }

        ClientMsg::Confirm { token, reason, .. } => {
            let s = current.expect("checked");
            let (app, out) = (app.clone(), out.clone());
            tokio::spawn(async move {
                if let Some(r) = crate::ops::confirm(&app, &s, &token, reason.clone()).await {
                    app.record_event("confirm", json!({ "user": s.username, "station": s.station, "reply": r }));
                    return reply(&out, id, r);
                }
                let o = app.commands.confirm(&requester(&s), &token, reason).await;
                app.record_event("confirm", json!({ "user": s.username, "station": s.station, "reply": o.reply }));
                for n in o.notices {
                    let _ = app.notices.send(n);
                }
                reply(&out, id, o.reply);
            });
        }

        ClientMsg::Cancel { token, .. } => {
            let s = current.expect("checked");
            let r = crate::ops::cancel(app, &s, &token).unwrap_or_else(|| app.commands.cancel(&requester(&s), &token));
            reply(out, id, r);
        }

        m @ (ClientMsg::ListTemplates { .. }
        | ClientMsg::PlanMission { .. }
        | ClientMsg::UploadMission { .. }
        | ClientMsg::StartProcedure { .. }
        | ClientMsg::CompleteStep { .. }
        | ClientMsg::OverrideStep { .. }
        | ClientMsg::CloseRecord { .. }
        | ClientMsg::ListRecords { .. }
        | ClientMsg::GetRecord { .. }
        | ClientMsg::GetFleet { .. }
        | ClientMsg::MaintenanceDone { .. }
        | ClientMsg::SetInMaintenance { .. }) => {
            let s = current.expect("checked");
            let (app, out) = (app.clone(), out.clone());
            tokio::spawn(async move {
                let r = crate::ops::handle(&app, &s, m).await;
                reply(&out, id, r);
            });
        }

        ClientMsg::AckAlert { alert_id, .. } => {
            let s = current.expect("checked");
            if !allowed(&s.roles, Action::AckAlert) {
                return reply(out, id, error("not_permitted", "observers cannot acknowledge alerts"));
            }
            let (ok, alert) = {
                let mut a = app.alerts.lock().unwrap();
                let ok = a.acknowledge(alert_id, &s.username);
                (ok, a.get(alert_id).cloned())
            };
            if !ok {
                return reply(out, id, error("unknown_alert", "that alert is no longer active"));
            }
            if let Some(al) = alert {
                app.audit("alert_ack", &actor(&s), al.aircraft, json!({ "alert": al.key, "level": al.level, "title": al.title }));
            }
            app.publish_alerts();
            reply(out, id, Reply::Ok { detail: None });
        }
    }
}
