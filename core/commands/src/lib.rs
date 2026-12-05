//! Command service: every command from every client passes here.
//!
//! 1. Permission check (role matrix).
//! 2. Authority check.
//! 3. State rules.
//! 4. Confirmation tier: tier 2/3 return a single-use token; the client must confirm.
//! 5. Send COMMAND_LONG and wait for COMMAND_ACK with a timeout and limited retries.
//! 6. Audit entry with the result.
//!
//! Checks 1-3 run again at confirmation time, because state can change while a dialog is open.

pub mod authority;
pub mod mavmap;
pub mod policy;

use authority::Authority;
use policy::{allowed, Action, Tiers};
use serde_json::json;
use skywin_links::LinkManager;
use skywin_proto::api::{AuthorityAction, CommandOutcome, ConfirmRequest, FlightCommand, PayloadCommand, Reply, Role, SigningAction, Text};
use skywin_proto::mavlink::dialects::common::*;
use skywin_proto::MavMessage;
use skywin_recorder::{Actor, AuditLog};
use skywin_vehicle::{Vehicle, VehicleStore};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

/// A COMMAND_ACK from an aircraft, published by the core's frame loop.
#[derive(Debug, Clone)]
pub struct Ack {
    pub system_id: u8,
    pub command: MavCmd,
    pub result: MavResult,
}

/// Hooks the core installs so the command service can consult the guided procedure (launch
/// gates) and report outcomes into the mission record, without depending on those crates.
pub trait CommandHooks: Send + Sync {
    /// `Err` refuses the command (e.g. "launch gate: GPS 3D fix ...").
    fn gate(&self, aircraft: u8, command: &FlightCommand) -> Result<(), Text>;
    /// Called once per command attempt with its final outcome, refusals included.
    fn result(&self, aircraft: u8, who: &Requester, command: &FlightCommand, outcome: CommandOutcome, detail: &str);
}

/// The session making a request.
#[derive(Debug, Clone)]
pub struct Requester {
    pub session: String,
    pub username: String,
    pub roles: Vec<Role>,
    pub station: String,
}

impl Requester {
    pub fn actor(&self) -> Actor {
        Actor {
            username: self.username.clone(),
            roles: self.roles.iter().map(|r| format!("{r:?}").to_lowercase()).collect::<Vec<_>>().join("+"),
            station: self.station.clone(),
        }
    }
}

/// Who must be told about something.
#[derive(Debug, Clone, PartialEq)]
pub enum NoticeTarget {
    Session(String),
    Role(Role),
    /// Every session logged in at this station.
    Station(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub target: NoticeTarget,
    pub level: u8,
    pub text: Text,
}

#[derive(Debug, Clone)]
enum Request {
    Command(FlightCommand),
    Authority(AuthorityAction),
    Signing(SigningAction),
}

impl Request {
    fn name(&self) -> &'static str {
        match self {
            Request::Command(c) => c.name(),
            Request::Authority(a) => policy::authority_name(a),
            Request::Signing(s) => s.name(),
        }
    }
}

struct Pending {
    session: String,
    aircraft: u8,
    request: Request,
    tier: u8,
    expires: Instant,
}

#[derive(Debug, Clone)]
pub struct AckPolicy {
    pub min_timeout: Duration,
    pub max_timeout: Duration,
    pub retries: u8,
    /// Total wait after the vehicle answered IN_PROGRESS.
    pub in_progress_wait: Duration,
}

impl Default for AckPolicy {
    fn default() -> Self {
        Self {
            min_timeout: Duration::from_millis(1500),
            max_timeout: Duration::from_secs(6),
            retries: 3,
            in_progress_wait: Duration::from_secs(10),
        }
    }
}

pub struct CommandService {
    pub vehicles: Arc<Mutex<VehicleStore>>,
    pub authority: Arc<Mutex<Authority>>,
    /// Camera and gimbal authority, separate from flight authority.
    pub payload_authority: Arc<Mutex<Authority>>,
    pub audit: Arc<Mutex<AuditLog>>,
    links: LinkManager,
    tiers: Tiers,
    acks: broadcast::Sender<Ack>,
    pending: Mutex<HashMap<String, Pending>>,
    inflight: Mutex<HashMap<u8, Arc<tokio::sync::Mutex<()>>>>,
    pub ack_policy: AckPolicy,
    hooks: OnceLock<Weak<dyn CommandHooks>>,
}

/// Result of a request: the reply for the client plus anyone else who must be told.
pub struct Outcome {
    pub reply: Reply,
    pub notices: Vec<Notice>,
}

impl From<Reply> for Outcome {
    fn from(reply: Reply) -> Self {
        Self { reply, notices: vec![] }
    }
}

fn result(outcome: CommandOutcome, detail: impl Into<Text>) -> Reply {
    Reply::result(outcome, detail)
}

/// "{user} at {station}".
fn at(user: &str, station: &str) -> Text {
    Text::new("{user} at {station}").var("user", user).var("station", station)
}

fn random_token() -> String {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).expect("OS random source");
    hex::encode(b)
}

impl CommandService {
    pub fn new(
        vehicles: Arc<Mutex<VehicleStore>>,
        authority: Arc<Mutex<Authority>>,
        audit: Arc<Mutex<AuditLog>>,
        links: LinkManager,
        tiers: Tiers,
    ) -> Self {
        let (acks, _) = broadcast::channel(256);
        let grace = authority.lock().unwrap().grace;
        Self {
            vehicles,
            payload_authority: Arc::new(Mutex::new(Authority::new(grace))),
            authority,
            audit,
            links,
            tiers,
            acks,
            pending: Mutex::new(HashMap::new()),
            inflight: Mutex::new(HashMap::new()),
            ack_policy: AckPolicy::default(),
            hooks: OnceLock::new(),
        }
    }

    pub fn set_hooks(&self, hooks: Weak<dyn CommandHooks>) {
        let _ = self.hooks.set(hooks);
    }

    fn hooks(&self) -> Option<Arc<dyn CommandHooks>> {
        self.hooks.get().and_then(|w| w.upgrade())
    }

    /// The frame loop publishes every COMMAND_ACK here.
    pub fn publish_ack(&self, ack: Ack) {
        let _ = self.acks.send(ack);
    }

    pub fn tiers(&self) -> &Tiers {
        &self.tiers
    }

    fn audit(&self, kind: &str, who: &Requester, aircraft: u8, detail: serde_json::Value) {
        if let Err(e) = self.audit.lock().unwrap().append(kind, &who.actor(), Some(aircraft), detail) {
            // Losing the audit trail is serious, but must never stop a command already sent.
            tracing::error!(error = %e, "audit write failed");
        }
    }

    fn vehicle(&self, aircraft: u8) -> Option<(Vehicle, bool, String)> {
        let store = self.vehicles.lock().unwrap();
        let v = store.get(aircraft)?.clone();
        let connected = v.connected(Instant::now(), &store.stale);
        Some((v, connected, store.name(aircraft)))
    }

    /// Checks 1-3. `Err` is the refusal reply (already audited).
    fn check(&self, who: &Requester, aircraft: u8, req: &Request, tier: u8) -> Result<(Vehicle, String), Reply> {
        let refuse = |outcome: CommandOutcome, detail: Text| {
            let english = detail.render();
            self.audit(
                kind_of(req),
                who,
                aircraft,
                json!({ "request": req.name(), "params": params_of(req), "tier": tier, "result": outcome, "detail": english }),
            );
            if let (Request::Command(c), Some(h)) = (req, self.hooks()) {
                h.result(aircraft, who, c, outcome, &english);
            }
            result(outcome, detail)
        };
        let action = match req {
            Request::Command(c) => policy::action_for(c),
            Request::Authority(AuthorityAction::TakeOver) => Action::TakeOver,
            Request::Authority(AuthorityAction::ClaimPayload | AuthorityAction::ReleasePayload) => Action::Payload,
            Request::Authority(_) => Action::ClaimOrRelease,
            Request::Signing(_) => Action::ManageKeys,
        };
        if !allowed(&who.roles, action) {
            return Err(refuse(
                CommandOutcome::NotPermitted,
                Text::new("your role ({roles}) may not {action}").var("roles", who.actor().roles).var("action", req.name().replace('_', " ")),
            ));
        }
        let Some((v, connected, name)) = self.vehicle(aircraft) else {
            return Err(refuse(CommandOutcome::NotConnected, Text::new("aircraft {id} has never been seen").var("id", aircraft.to_string())));
        };
        if let Request::Command(cmd) = req {
            if !connected {
                return Err(refuse(CommandOutcome::NotConnected, Text::new("{name} is not connected").var("name", name.as_str())));
            }
            if !self.authority.lock().unwrap().holds(aircraft, &who.station, &who.username) {
                let holder = self.authority.lock().unwrap().holder(aircraft).cloned();
                let detail = match holder {
                    Some(h) => Text::new("command authority for {name} is held by {user} at {station}").var("user", h.username).var("station", h.station),
                    None => Text::new("take command authority for {name} first"),
                }
                .var("name", name.as_str());
                return Err(refuse(CommandOutcome::NoAuthority, detail));
            }
            if let Err(why) = mavmap::validate(cmd, &v) {
                return Err(refuse(CommandOutcome::Invalid, why));
            }
            if let Some(h) = self.hooks()
                && let Err(why) = h.gate(aircraft, cmd) {
                    return Err(refuse(CommandOutcome::Invalid, why));
                }
        }
        if let Request::Signing(action) = req {
            // A key change on an aircraft in the air could lock every station out of it.
            if !connected {
                return Err(refuse(CommandOutcome::NotConnected, Text::new("{name} is not connected").var("name", name.as_str())));
            }
            if v.airborne() || v.armed != Some(false) {
                return Err(refuse(CommandOutcome::Invalid, Text::new("{name} must be disarmed on the ground to change its signing key").var("name", name.as_str())));
            }
            let pending = self.links.signer().and_then(|s| s.pending_key(aircraft));
            if self.links.signer().is_none() {
                return Err(refuse(CommandOutcome::Invalid, Text::new("this station does not sign (no signing section in its config)")));
            }
            if pending.is_none() {
                let why = match action {
                    SigningAction::LoadKey => Text::new("{name} has no new key to load; generate or rotate one first"),
                    SigningAction::ConfirmKeyLoaded => Text::new("{name} has no new key to confirm; generate or rotate one first"),
                };
                return Err(refuse(CommandOutcome::Invalid, why.var("name", name.as_str())));
            }
        }
        Ok((v, name))
    }

    /// A flight command request.
    pub async fn command(&self, who: &Requester, aircraft: u8, cmd: FlightCommand) -> Outcome {
        let req = Request::Command(cmd.clone());
        let tier = self.tiers.command(&cmd);
        let (v, name) = match self.check(who, aircraft, &req, tier) {
            Ok(x) => x,
            Err(r) => return r.into(),
        };
        if tier == 1 {
            return self.execute(who, aircraft, cmd, tier, None).await;
        }
        let (effect, warning) = mavmap::effect(&cmd, &v, &name);
        self.ask_confirmation(who, aircraft, req, tier, effect, warning).into()
    }

    pub async fn authority_action(&self, who: &Requester, aircraft: u8, action: AuthorityAction) -> Outcome {
        let req = Request::Authority(action.clone());
        let tier = self.tiers.authority(&action);
        let (_, name) = match self.check(who, aircraft, &req, tier) {
            Ok(x) => x,
            Err(r) => return r.into(),
        };
        if tier == 1 {
            return self.apply_authority(who, aircraft, action, tier, None);
        }
        let (effect, warning): (Text, Option<Text>) = match &action {
            AuthorityAction::Claim => (Text::new("Take command authority for {name}."), None),
            AuthorityAction::Release => (Text::new("Release command authority for {name}."), None),
            AuthorityAction::Request => {
                let holder = self.authority.lock().unwrap().holder(aircraft).cloned();
                (
                    Text::new("Ask {holder} to hand command authority for {name} to this station.")
                        .var("holder", holder.map_or(Text::new("the holder"), |h| at(&h.username, &h.station))),
                    None,
                )
            }
            AuthorityAction::Offer { to_station } => (
                Text::new("Offer command authority for {name} to station {station}. You keep it until they accept.").var("station", to_station.as_str()),
                None,
            ),
            AuthorityAction::Accept => {
                let t = self.authority.lock().unwrap().transfer(aircraft).cloned();
                match t {
                    Some(t) if t.kind == skywin_proto::api::TransferKind::Request => (
                        Text::new("Hand command authority for {name} to {who}. This station can no longer command it.").var("who", at(&t.from_user, &t.from_station)),
                        None,
                    ),
                    Some(t) => (
                        Text::new("Take command authority for {name} from {who}. This station will fly it.").var("who", at(&t.from_user, &t.from_station)),
                        None,
                    ),
                    None => (Text::new("Accept the pending transfer for {name}."), None),
                }
            }
            AuthorityAction::Decline => (Text::new("Decline the transfer for {name}."), None),
            AuthorityAction::ClaimPayload => (Text::new("Take camera control for {name}."), None),
            AuthorityAction::ReleasePayload => (Text::new("Release camera control for {name}."), None),
            AuthorityAction::TakeOver => {
                let holder = self.authority.lock().unwrap().holder(aircraft).cloned();
                (
                    Text::new("Take command authority for {name} now, without waiting for the holder."),
                    Some(match holder {
                        Some(h) => Text::new("{who} loses command of {name} immediately.").var("who", at(&h.username, &h.station)).var("name", name.as_str()),
                        None => Text::new("Nobody holds authority now; a normal claim is enough."),
                    }),
                )
            }
        };
        let effect = effect.var("name", name.as_str());
        self.ask_confirmation(who, aircraft, req, tier, effect, warning).into()
    }

    /// A signing key action (SE-03): admin only, on the ground, always confirmed (tier 3).
    pub async fn signing(&self, who: &Requester, aircraft: u8, action: SigningAction) -> Outcome {
        let req = Request::Signing(action.clone());
        let tier = self.tiers.signing(&action);
        let (_, name) = match self.check(who, aircraft, &req, tier) {
            Ok(x) => x,
            Err(r) => return r.into(),
        };
        let id = self.links.signer().and_then(|s| s.pending_key(aircraft)).map(|(id, _)| id).unwrap_or_default();
        let (effect, warning) = match action {
            SigningAction::LoadKey => (
                Text::new("Send signing key {id} to {name}. Once {name} signs with it, this station signs every message to {name} with it."),
                Text::new("Where {name} enforces signing, any station without this key can no longer command it."),
            ),
            SigningAction::ConfirmKeyLoaded => (
                Text::new("Treat key {id} as loaded on {name} without seeing {name} use it, and sign every message to {name} with it."),
                Text::new("If {name} does not hold this key and enforces signing, it will ignore this station."),
            ),
        };
        let effect = effect.var("id", id.as_str()).var("name", name.as_str());
        let warning = Some(warning.var("name", name.as_str()));
        if tier == 1 {
            return self.apply_signing(who, aircraft, action, tier, None).await;
        }
        self.ask_confirmation(who, aircraft, req, tier, effect, warning).into()
    }

    async fn apply_signing(&self, who: &Requester, aircraft: u8, action: SigningAction, tier: u8, reason: Option<String>) -> Outcome {
        let name = self.vehicles.lock().unwrap().name(aircraft);
        let Some(signer) = self.links.signer().cloned() else {
            return result(CommandOutcome::Invalid, Text::new("this station does not sign")).into();
        };
        let Some((id, key)) = signer.pending_key(aircraft) else {
            return result(CommandOutcome::Invalid, Text::new("{name} has no new key").var("name", name.as_str())).into();
        };
        let (outcome, detail, link) = match action {
            SigningAction::LoadKey => {
                let msg = MavMessage::SETUP_SIGNING(SETUP_SIGNING_DATA {
                    target_system: aircraft,
                    target_component: 1,
                    secret_key: key,
                    initial_timestamp: skywin_signing::frame::timestamp_now(),
                });
                // SETUP_SIGNING has no acknowledgement: the aircraft signing its own messages
                // with the new key is the confirmation. Sent signed with the active key (an
                // aircraft holding one only accepts a new key that way), or unsigned for the
                // first key. Repeated in case the radio drops it.
                let mut link = None;
                let mut loaded = false;
                for _ in 0..3 {
                    link = self.links.send_to(aircraft, &msg).or(link);
                    let until = Instant::now() + Duration::from_secs(1);
                    while Instant::now() < until {
                        if signer.with_store(|s| s.active(aircraft).map(|(a, _)| a == id)).unwrap_or(false) {
                            loaded = true;
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    if loaded {
                        break;
                    }
                }
                if loaded {
                    (CommandOutcome::Accepted, Text::new("{name} signs with key {id}; this station now signs with it"), link)
                } else if link.is_none() {
                    (CommandOutcome::NotConnected, Text::new("no link reaches {name}"), link)
                } else {
                    (
                        CommandOutcome::TimedOut,
                        Text::new("key {id} sent, but {name} has not been seen signing with it. Signing may be off on {name} (MAV_SIGN_CFG 0). Check, then confirm the key by hand if {name} holds it."),
                        link,
                    )
                }
            }
            SigningAction::ConfirmKeyLoaded => match signer.confirm_loaded(aircraft) {
                Ok(Some(k)) => (CommandOutcome::Accepted, Text::new("key {id} is now the active key for {name}").var("id", k.id), None),
                Ok(None) => (CommandOutcome::Invalid, Text::new("{name} has no new key"), None),
                Err(e) => (CommandOutcome::VehicleFailed, Text::new("the key file could not be updated: {error}").var("error", e.to_string()), None),
            },
        };
        // Every template gets `name` and `id`; a placeholder a template lacks is ignored.
        let detail = detail.var("name", name.as_str()).var("id", id.as_str());
        self.audit(
            "signing",
            who,
            aircraft,
            json!({ "request": action.name(), "key_id": id, "tier": tier, "reason": reason, "result": outcome, "detail": detail.render(), "link": link }),
        );
        let notices = vec![Notice {
            target: NoticeTarget::Role(Role::Commander),
            level: 2,
            text: match action {
                SigningAction::LoadKey => Text::new("{who}: load key for {name} ({id}): {detail}"),
                SigningAction::ConfirmKeyLoaded => Text::new("{who}: confirm key loaded for {name} ({id}): {detail}"),
            }
            .var("who", at(&who.username, &who.station))
            .var("name", name.as_str())
            .var("id", id.as_str())
            .var("detail", detail.clone()),
        }];
        Outcome { reply: result(outcome, detail), notices }
    }

    fn ask_confirmation(
        &self,
        who: &Requester,
        aircraft: u8,
        request: Request,
        tier: u8,
        effect: Text,
        warning: Option<Text>,
    ) -> Reply {
        let token = random_token();
        let mut pending = self.pending.lock().unwrap();
        let now = Instant::now();
        pending.retain(|_, p| p.expires > now);
        pending.insert(
            token.clone(),
            Pending {
                session: who.session.clone(),
                aircraft,
                request,
                tier,
                expires: now + Duration::from_millis(self.tiers.confirm_timeout_ms),
            },
        );
        Reply::ConfirmRequired {
            confirm: Box::new(ConfirmRequest {
                token,
                tier,
                effect: effect.render(),
                warning: warning.as_ref().map(Text::render),
                effect_tr: effect,
                warning_tr: warning,
                reason_required: tier >= 3,
                expires_in_ms: self.tiers.confirm_timeout_ms,
                hold_ms: if tier >= 3 { self.tiers.hold_ms } else { 0 },
            }),
        }
    }

    pub async fn confirm(&self, who: &Requester, token: &str, reason: Option<String>) -> Outcome {
        let p = {
            let mut pending = self.pending.lock().unwrap();
            match pending.remove(token) {
                Some(p) if p.session == who.session && p.expires > Instant::now() => p,
                Some(p) if p.session != who.session => {
                    // Not yours: put it back untouched.
                    pending.insert(token.to_string(), p);
                    return result(CommandOutcome::ConfirmationExpired, "unknown confirmation").into();
                }
                Some(p) => {
                    drop(pending);
                    self.audit(
                        kind_of(&p.request),
                        who,
                        p.aircraft,
                        json!({ "request": p.request.name(), "params": params_of(&p.request), "tier": p.tier, "result": CommandOutcome::ConfirmationExpired }),
                    );
                    return result(CommandOutcome::ConfirmationExpired, "the confirmation expired; send the command again").into();
                }
                None => return result(CommandOutcome::ConfirmationExpired, "unknown confirmation").into(),
            }
        };
        let reason = reason.map(|r| r.trim().to_string()).filter(|r| !r.is_empty());
        if p.tier >= 3 && reason.as_ref().is_none_or(|r| r.len() < 3) {
            // Keep it pending so the operator can add the reason.
            self.pending.lock().unwrap().insert(token.to_string(), p);
            return Reply::error("reason_required", Text::new("a reason is required for this action")).into();
        }
        // State may have changed while the dialog was open.
        if let Err(r) = self.check(who, p.aircraft, &p.request, p.tier) {
            return r.into();
        }
        match p.request {
            Request::Command(cmd) => self.execute(who, p.aircraft, cmd, p.tier, reason).await,
            Request::Authority(a) => self.apply_authority(who, p.aircraft, a, p.tier, reason),
            Request::Signing(s) => self.apply_signing(who, p.aircraft, s, p.tier, reason).await,
        }
    }

    pub fn cancel(&self, who: &Requester, token: &str) -> Reply {
        let mut pending = self.pending.lock().unwrap();
        match pending.get(token) {
            Some(p) if p.session == who.session => {
                let p = pending.remove(token).expect("present");
                drop(pending);
                self.audit(
                    kind_of(&p.request),
                    who,
                    p.aircraft,
                    json!({ "request": p.request.name(), "params": params_of(&p.request), "tier": p.tier, "result": CommandOutcome::Cancelled }),
                );
                result(CommandOutcome::Cancelled, "cancelled")
            }
            _ => result(CommandOutcome::ConfirmationExpired, "unknown confirmation"),
        }
    }

    fn apply_authority(&self, who: &Requester, aircraft: u8, action: AuthorityAction, tier: u8, reason: Option<String>) -> Outcome {
        let airborne = self.vehicle(aircraft).is_none_or(|(v, _, _)| v.airborne());
        let name = self.vehicles.lock().unwrap().name(aircraft);
        let mut notices = vec![];
        if let AuthorityAction::Request | AuthorityAction::Offer { .. } | AuthorityAction::Accept | AuthorityAction::Decline | AuthorityAction::ClaimPayload | AuthorityAction::ReleasePayload = action {
            return self.transfer_authority(who, aircraft, action, tier, &name);
        }
        let res = {
            let mut a = self.authority.lock().unwrap();
            match &action {
                AuthorityAction::Claim => a.claim(aircraft, &who.station, &who.username, &who.session).map(|_| None),
                AuthorityAction::Release => a.release(aircraft, &who.station, &who.username, airborne).map(|_| None),
                AuthorityAction::TakeOver => Ok(a.take_over(aircraft, &who.station, &who.username, &who.session)),
                _ => unreachable!("handled above"),
            }
        };
        let (reply, ok, previous) = match res {
            Ok(prev) => {
                if let Some(h) = &prev {
                    notices.push(Notice {
                        target: NoticeTarget::Session(h.session.clone()),
                        level: 1,
                        text: Text::new("{who} took command authority for {name}: {reason}")
                            .var("who", at(&who.username, &who.station))
                            .var("name", name.as_str())
                            .var("reason", reason.clone().unwrap_or_default()),
                    });
                }
                let detail = match &action {
                    AuthorityAction::Claim | AuthorityAction::TakeOver => Text::new("{station} holds command authority for {name}").var("station", who.station.as_str()),
                    AuthorityAction::Release => Text::new("command authority for {name} released"),
                    _ => Text::lit(""),
                }
                .var("name", name.as_str());
                (Reply::ok(Some(detail)), true, prev.map(|h| format!("{} at {}", h.username, h.station)))
            }
            Err(e) => (Reply::error("authority", e.text(false)), false, None),
        };
        self.audit(
            "authority",
            who,
            aircraft,
            json!({ "request": policy::authority_name(&action), "tier": tier, "ok": ok, "reason": reason, "previous_holder": previous,
                    "detail": reply_detail(&reply) }),
        );
        Outcome { reply, notices }
    }

    /// Requests, offers and their answers, and the payload authority.
    fn transfer_authority(&self, who: &Requester, aircraft: u8, action: AuthorityAction, tier: u8, name: &str) -> Outcome {
        use skywin_proto::api::TransferKind;
        let mut notices = vec![];
        let me = at(&who.username, &who.station);
        let res: Result<Text, Text> = match &action {
            AuthorityAction::Request => {
                let r = self.authority.lock().unwrap().request(aircraft, &who.station, &who.username, &who.session);
                r.map(|_| {
                    if let Some(h) = self.authority.lock().unwrap().holder(aircraft) {
                        notices.push(Notice {
                            target: NoticeTarget::Session(h.session.clone()),
                            level: 2,
                            text: Text::new("{who} asks for command authority of {name}. Accept or decline on the Fly tab.").var("who", me.clone()).var("name", name),
                        });
                    }
                    Text::new("asked for command authority of {name}").var("name", name)
                })
                .map_err(|e| e.text(false))
            }
            AuthorityAction::Offer { to_station } => {
                let r = self.authority.lock().unwrap().offer(aircraft, &who.station, &who.username, &who.session, to_station);
                r.map(|_| {
                    notices.push(Notice {
                        target: NoticeTarget::Station(to_station.clone()),
                        level: 2,
                        text: Text::new("{who} offers you command authority of {name}. Accept or decline on the Fly tab.").var("who", me.clone()).var("name", name),
                    });
                    Text::new("offered command authority of {name} to {station}").var("name", name).var("station", to_station.as_str())
                })
                .map_err(|e| e.text(false))
            }
            AuthorityAction::Accept => {
                let kind = self.authority.lock().unwrap().transfer(aircraft).map(|t| t.kind);
                let r = self.authority.lock().unwrap().accept(aircraft, &who.station, &who.username, &who.session);
                r.map(|(prev, next)| {
                    // Tell the other side.
                    let other = if kind == Some(TransferKind::Request) { next.session.clone() } else { prev.session.clone() };
                    notices.push(Notice {
                        target: NoticeTarget::Session(other),
                        level: 2,
                        text: Text::new("Command authority of {name} moved from {from} to {to}.")
                            .var("name", name)
                            .var("from", prev.station.as_str())
                            .var("to", at(&next.username, &next.station)),
                    });
                    Text::new("{who} now holds command authority of {name}").var("who", at(&next.username, &next.station)).var("name", name)
                })
                .map_err(|e| e.text(false))
            }
            AuthorityAction::Decline => {
                let r = self.authority.lock().unwrap().decline(aircraft, &who.station, &who.username);
                r.map(|t| {
                    if t.from_session != who.session {
                        notices.push(Notice {
                            target: NoticeTarget::Session(t.from_session.clone()),
                            level: 3,
                            text: Text::new("{who} declined the authority transfer for {name}.").var("who", me.clone()).var("name", name),
                        });
                    }
                    Text::new("transfer declined")
                })
                .map_err(|e| e.text(false))
            }
            AuthorityAction::ClaimPayload => {
                let mut p = self.payload_authority.lock().unwrap();
                // The commander may always take the payload; it is not flight-critical.
                let prev = if who.roles.contains(&Role::Commander) {
                    p.take_over(aircraft, &who.station, &who.username, &who.session)
                } else {
                    match p.claim(aircraft, &who.station, &who.username, &who.session) {
                        Ok(()) => None,
                        Err(e) => return Outcome { reply: Reply::error("authority", e.text(true)), notices },
                    }
                };
                if let Some(h) = prev {
                    notices.push(Notice {
                        target: NoticeTarget::Session(h.session),
                        level: 2,
                        text: Text::new("{who} took camera control of {name}.").var("who", me.clone()).var("name", name),
                    });
                }
                Ok(Text::new("{station} controls the camera of {name}").var("station", who.station.as_str()).var("name", name))
            }
            AuthorityAction::ReleasePayload => self
                .payload_authority
                .lock()
                .unwrap()
                .release(aircraft, &who.station, &who.username, false)
                .map(|_| Text::new("camera control of {name} released").var("name", name))
                .map_err(|e| e.text(true)),
            _ => unreachable!("only transfer and payload actions"),
        };
        let ok = res.is_ok();
        let reply = match res {
            Ok(d) => Reply::ok(Some(d)),
            Err(m) => Reply::error("authority", m),
        };
        self.audit(
            "authority",
            who,
            aircraft,
            json!({ "request": policy::authority_name(&action), "params": action, "tier": tier, "ok": ok, "detail": reply_detail(&reply) }),
        );
        Outcome { reply, notices }
    }

    /// Camera and gimbal commands: payload role, payload authority, tier 1, acknowledged.
    pub async fn payload(&self, who: &Requester, aircraft: u8, cmd: PayloadCommand) -> Outcome {
        let refuse = |outcome: CommandOutcome, detail: Text| {
            self.audit("payload", who, aircraft, json!({ "request": cmd.name(), "params": cmd, "result": outcome, "detail": detail.render() }));
            Outcome::from(result(outcome, detail))
        };
        if !allowed(&who.roles, Action::Payload) {
            return refuse(CommandOutcome::NotPermitted, Text::new("your role ({roles}) may not control the camera").var("roles", who.actor().roles));
        }
        let Some((_, connected, name)) = self.vehicle(aircraft) else {
            return refuse(CommandOutcome::NotConnected, Text::new("aircraft not known"));
        };
        if !connected {
            return refuse(CommandOutcome::NotConnected, Text::new("{name} is not connected").var("name", name.as_str()));
        }
        if !self.payload_authority.lock().unwrap().holds(aircraft, &who.station, &who.username) {
            let holder = self.payload_authority.lock().unwrap().holder(aircraft).cloned();
            return refuse(
                CommandOutcome::NoAuthority,
                match holder {
                    Some(h) => Text::new("camera control of {name} is held by {who}").var("who", at(&h.username, &h.station)),
                    None => Text::new("take camera control of {name} first"),
                }
                .var("name", name.as_str()),
            );
        }
        let data = mavmap::payload_to_mavlink(aircraft, &cmd);
        let lock = self.inflight.lock().unwrap().entry(aircraft).or_default().clone();
        let _guard = lock.lock().await;
        let (outcome, detail, link, attempts) = self.send_and_wait(aircraft, data).await;
        self.audit(
            "payload",
            who,
            aircraft,
            json!({ "request": cmd.name(), "params": cmd, "tier": 1, "result": outcome, "detail": detail.render(), "link": link, "attempts": attempts }),
        );
        result(outcome, detail).into()
    }

    async fn execute(&self, who: &Requester, aircraft: u8, cmd: FlightCommand, tier: u8, reason: Option<String>) -> Outcome {
        let Some((v, _, name)) = self.vehicle(aircraft) else {
            return result(CommandOutcome::NotConnected, Text::new("aircraft not known")).into();
        };
        let data = match mavmap::to_mavlink(aircraft, &cmd, &v) {
            Ok(d) => d,
            Err(why) => {
                self.audit("command", who, aircraft, json!({ "request": cmd.name(), "params": cmd, "tier": tier, "result": CommandOutcome::Invalid, "detail": why }));
                return result(CommandOutcome::Invalid, why).into();
            }
        };
        // One command at a time per aircraft, so acknowledgements cannot be confused.
        let lock = self.inflight.lock().unwrap().entry(aircraft).or_default().clone();
        let _guard = lock.lock().await;
        let started = Instant::now();
        let (outcome, detail, link, attempts) = self.send_and_wait(aircraft, data).await;
        let rtt_ms = started.elapsed().as_millis() as u64;
        let english = detail.render();
        self.audit(
            "command",
            who,
            aircraft,
            json!({ "request": cmd.name(), "params": cmd, "tier": tier, "reason": reason, "result": outcome,
                    "detail": english, "link": link, "attempts": attempts, "elapsed_ms": rtt_ms }),
        );
        if let Some(h) = self.hooks() {
            h.result(aircraft, who, &cmd, outcome, &english);
        }
        let mut notices = vec![];
        if tier >= 3 {
            notices.push(Notice {
                target: NoticeTarget::Role(Role::Commander),
                level: 1,
                text: Text::new("{who} sent {command} to {name} ({outcome}): {reason}")
                    .var("who", at(&who.username, &who.station))
                    .var("command", cmd.name().replace('_', " "))
                    .var("name", name.as_str())
                    .var("outcome", format!("{outcome:?}"))
                    .var("reason", reason.unwrap_or_default()),
            });
        }
        Outcome { reply: result(outcome, detail), notices }
    }

    /// Send and wait for the matching COMMAND_ACK. Returns outcome, detail, link and attempts.
    async fn send_and_wait(&self, aircraft: u8, mut data: COMMAND_LONG_DATA) -> (CommandOutcome, Text, Option<String>, u8) {
        let mut rx = self.acks.subscribe();
        let p = &self.ack_policy;
        let rtt = self.links.rtt_ms(aircraft).unwrap_or(0.0);
        let per_try = Duration::from_millis((3.0 * rtt) as u64).clamp(p.min_timeout, p.max_timeout);
        let mut link = None;
        for attempt in 0..=p.retries {
            data.confirmation = attempt;
            match self.links.send_to(aircraft, &MavMessage::COMMAND_LONG(data.clone())) {
                Some(l) => link = Some(l),
                None => return (CommandOutcome::NotConnected, Text::new("no link currently reaches the aircraft"), link, attempt),
            }
            let mut deadline = tokio::time::Instant::now() + per_try;
            loop {
                match tokio::time::timeout_at(deadline, rx.recv()).await {
                    Err(_) => break, // this attempt timed out
                    Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                    Ok(Err(broadcast::error::RecvError::Closed)) => {
                        return (CommandOutcome::TimedOut, Text::new("acknowledgement channel closed"), link, attempt + 1)
                    }
                    Ok(Ok(ack)) if ack.system_id == aircraft && ack.command == data.command => {
                        let n = attempt + 1;
                        return match ack.result {
                            MavResult::MAV_RESULT_ACCEPTED => (CommandOutcome::Accepted, Text::new("accepted by the aircraft"), link, n),
                            MavResult::MAV_RESULT_IN_PROGRESS => {
                                deadline = tokio::time::Instant::now() + p.in_progress_wait;
                                continue;
                            }
                            MavResult::MAV_RESULT_DENIED | MavResult::MAV_RESULT_TEMPORARILY_REJECTED => (
                                CommandOutcome::VehicleDenied,
                                Text::new("refused by the aircraft ({result}); see its message").var("result", short(&ack.result)),
                                link,
                                n,
                            ),
                            other => (CommandOutcome::VehicleFailed, Text::new("aircraft answered {result}").var("result", short(&other)), link, n),
                        };
                    }
                    Ok(Ok(_)) => continue,
                }
            }
        }
        (
            CommandOutcome::TimedOut,
            Text::new("no acknowledgement after {n} attempts").var("n", (p.retries as u32 + 1).to_string()),
            link,
            p.retries + 1,
        )
    }
}

/// The English detail of a reply, for the audit log.
fn reply_detail(r: &Reply) -> Option<String> {
    match r {
        Reply::Ok { detail, .. } => detail.clone(),
        Reply::Error { message, .. } => Some(message.clone()),
        _ => None,
    }
}

fn short(r: &MavResult) -> String {
    format!("{r:?}").trim_start_matches("MAV_RESULT_").to_lowercase().replace('_', " ")
}

fn kind_of(req: &Request) -> &'static str {
    match req {
        Request::Command(_) => "command",
        Request::Authority(_) => "authority",
        Request::Signing(_) => "signing",
    }
}

fn params_of(req: &Request) -> serde_json::Value {
    match req {
        Request::Command(c) => serde_json::to_value(c).unwrap_or_default(),
        Request::Authority(a) => serde_json::to_value(a).unwrap_or_default(),
        Request::Signing(s) => serde_json::to_value(s).unwrap_or_default(),
    }
}
