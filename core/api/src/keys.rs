//! Signing key management for admins (plan section 11, SE-03): list the keys this station
//! holds, generate an aircraft's first key, rotate one aircraft's key or every key (a lost
//! laptop triggers rotation). These change only the station's key file. Loading a key onto an
//! aircraft goes through the command service (`ClientMsg::Signing`). The audit log records key
//! ids, never keys.

use crate::App;
use serde_json::json;
use skywin_auth::Session;
use skywin_commands::policy::{allowed, Action};
use skywin_proto::api::{ClientMsg, Reply, SigningKeyInfo, SigningKeyMeta, SigningKeyRetired};
use skywin_proto::api::Text;
use skywin_recorder::Actor;

fn error(code: &str, message: impl Into<skywin_proto::api::Text>) -> Reply {
    Reply::error(code, message)
}

fn meta(m: &skywin_signing::KeyMeta) -> SigningKeyMeta {
    SigningKeyMeta {
        id: m.id.clone(),
        created_utc_ms: m.created_utc_ms,
        created_by: m.created_by.clone(),
        loaded_utc_ms: m.loaded_utc_ms,
        reason: m.reason.clone(),
    }
}

/// Every aircraft's keys at this station, for the admin page.
pub fn list(app: &App) -> Reply {
    let Some(signer) = app.links.signer() else { return Reply::SigningKeys { signing: false, keys: vec![] } };
    let summary = signer.with_store(|s| s.summary());
    let vehicles = app.vehicles.lock().unwrap();
    let keys = summary
        .iter()
        .map(|k| SigningKeyInfo {
            aircraft: k.aircraft,
            name: vehicles.name(k.aircraft),
            active: k.active.as_ref().map(meta),
            pending: k.pending.as_ref().map(meta),
            history: k
                .history
                .iter()
                .map(|r| SigningKeyRetired { key: meta(&r.key), ended_utc_ms: r.ended_utc_ms, ended: r.ended.clone(), end_reason: r.end_reason.clone() })
                .collect(),
        })
        .collect();
    Reply::SigningKeys { signing: true, keys }
}

pub fn handle(app: &App, s: &Session, msg: ClientMsg) -> Reply {
    if !allowed(&s.roles, Action::ManageKeys) {
        return error("not_permitted", Text::new("only an admin manages signing keys"));
    }
    let Some(signer) = app.links.signer() else {
        return error("no_signing", Text::new("this station does not sign (no signing section in its config)"));
    };
    let actor = Actor { username: s.username.clone(), roles: s.roles_label(), station: s.station.clone() };
    let by = format!("{} at {}", s.username, s.station);
    let now = skywin_proto::time::utc_ms();
    match msg {
        ClientMsg::SigningKeys { .. } => list(app),
        ClientMsg::GenerateKey { aircraft, .. } => match signer.with_store(|k| k.generate(aircraft, &by, now)) {
            Ok(m) => {
                app.audit("signing", &actor, Some(aircraft), json!({ "event": "key_generated", "key_id": m.id }));
                list(app)
            }
            Err(e) => error("signing", e.to_string()),
        },
        ClientMsg::RotateKey { aircraft, reason, .. } => {
            let reason = reason.trim().to_string();
            if reason.chars().count() < 3 {
                return error("reason_required", Text::new("say why the key is rotated (for example: laptop SW-L2 lost)"));
            }
            let targets: Vec<u8> = match aircraft {
                Some(a) => vec![a],
                // Every aircraft with an active key: after a lost laptop, all of them.
                None => signer.with_store(|k| k.summary()).into_iter().filter(|k| k.active.is_some()).map(|k| k.aircraft).collect(),
            };
            if targets.is_empty() {
                return error("signing", Text::new("no aircraft has an active key to rotate"));
            }
            for a in targets {
                match signer.with_store(|k| k.rotate(a, &by, &reason, now)) {
                    Ok(m) => app.audit("signing", &actor, Some(a), json!({ "event": "key_rotated", "key_id": m.id, "reason": reason })),
                    Err(e) => return error("signing", e.to_string()),
                }
            }
            list(app)
        }
        _ => error("bad_request", Text::new("not a signing key request")),
    }
}
