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
use skywin_proto::api::{AuthorityAction, CommandOutcome, ConfirmRequest, FlightCommand, PayloadCommand, Reply, Role};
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
    fn gate(&self, aircraft: u8, command: &FlightCommand) -> Result<(), String>;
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
    pub text: String,
}

#[derive(Debug, Clone)]
enum Request {
    Command(FlightCommand),
    Authority(AuthorityAction),
}

impl Request {
    fn name(&self) -> &'static str {
        match self {
            Request::Command(c) => c.name(),
            Request::Authority(a) => policy::authority_name(a),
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

fn result(outcome: CommandOutcome, detail: impl Into<String>) -> Reply {
    Reply::CommandResult { outcome, detail: detail.into() }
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
        let refuse = |outcome: CommandOutcome, detail: String| {
            self.audit(
                kind_of(req),
                who,
                aircraft,
                json!({ "request": req.name(), "params": params_of(req), "tier": tier, "result": outcome, "detail": detail }),
            );
            if let (Request::Command(c), Some(h)) = (req, self.hooks()) {
                h.result(aircraft, who, c, outcome, &detail);
            }
            result(outcome, detail)
        };
        let action = match req {
            Request::Command(c) => policy::action_for(c),
            Request::Authority(AuthorityAction::TakeOver) => Action::TakeOver,
            Request::Authority(AuthorityAction::ClaimPayload | AuthorityAction::ReleasePayload) => Action::Payload,
            Request::Authority(_) => Action::ClaimOrRelease,
        };
        if !allowed(&who.roles, action) {
            return Err(refuse(
                CommandOutcome::NotPermitted,
                format!("your role ({}) may not {}", who.actor().roles, req.name().replace('_', " ")),
            ));
        }
        let Some((v, connected, name)) = self.vehicle(aircraft) else {
            return Err(refuse(CommandOutcome::NotConnected, format!("aircraft {aircraft} has never been seen")));
        };
        if let Request::Command(cmd) = req {
            if !connected {
                return Err(refuse(CommandOutcome::NotConnected, format!("{name} is not connected")));
            }
            if !self.authority.lock().unwrap().holds(aircraft, &who.station, &who.username) {
                let holder = self.authority.lock().unwrap().holder(aircraft).cloned();
                let detail = match holder {
                    Some(h) => format!("command authority for {name} is held by {} at {}", h.username, h.station),
                    None => format!("take command authority for {name} first"),
                };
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
        let (effect, warning) = match &action {
            AuthorityAction::Claim => (format!("Take command authority for {name}."), None),
            AuthorityAction::Release => (format!("Release command authority for {name}."), None),
            AuthorityAction::Request => {
                let holder = self.authority.lock().unwrap().holder(aircraft).cloned();
                (
                    format!(
                        "Ask {} to hand command authority for {name} to this station.",
                        holder.map_or("the holder".into(), |h| format!("{} at {}", h.username, h.station))
                    ),
                    None,
                )
            }
            AuthorityAction::Offer { to_station } => (format!("Offer command authority for {name} to station {to_station}. You keep it until they accept."), None),
            AuthorityAction::Accept => {
                let t = self.authority.lock().unwrap().transfer(aircraft).cloned();
                match t {
                    Some(t) if t.kind == skywin_proto::api::TransferKind::Request => {
                        (format!("Hand command authority for {name} to {} at {}. This station can no longer command it.", t.from_user, t.from_station), None)
                    }
                    Some(t) => (format!("Take command authority for {name} from {} at {}. This station will fly it.", t.from_user, t.from_station), None),
                    None => (format!("Accept the pending transfer for {name}."), None),
                }
            }
            AuthorityAction::Decline | AuthorityAction::ClaimPayload | AuthorityAction::ReleasePayload => {
                (format!("{} for {name}.", policy::authority_name(&action).replace('_', " ")), None)
            }
            AuthorityAction::TakeOver => {
                let holder = self.authority.lock().unwrap().holder(aircraft).cloned();
                (
                    format!("Take command authority for {name} now, without waiting for the holder."),
                    Some(match holder {
                        Some(h) => format!("{} at {} loses command of {name} immediately.", h.username, h.station),
                        None => "Nobody holds authority now; a normal claim is enough.".into(),
                    }),
                )
            }
        };
        self.ask_confirmation(who, aircraft, req, tier, effect, warning).into()
    }

    fn ask_confirmation(
        &self,
        who: &Requester,
        aircraft: u8,
        request: Request,
        tier: u8,
        effect: String,
        warning: Option<String>,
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
            confirm: ConfirmRequest {
                token,
                tier,
                effect,
                warning,
                reason_required: tier >= 3,
                expires_in_ms: self.tiers.confirm_timeout_ms,
                hold_ms: if tier >= 3 { self.tiers.hold_ms } else { 0 },
            },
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
            return Reply::Error { code: "reason_required".into(), message: "a reason is required for this action".into() }.into();
        }
        // State may have changed while the dialog was open.
        if let Err(r) = self.check(who, p.aircraft, &p.request, p.tier) {
            return r.into();
        }
        match p.request {
            Request::Command(cmd) => self.execute(who, p.aircraft, cmd, p.tier, reason).await,
            Request::Authority(a) => self.apply_authority(who, p.aircraft, a, p.tier, reason),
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
                        text: format!(
                            "{} at {} took command authority for {name}: {}",
                            who.username,
                            who.station,
                            reason.clone().unwrap_or_default()
                        ),
                    });
                }
                let detail = match &action {
                    AuthorityAction::Claim | AuthorityAction::TakeOver => format!("{} holds command authority for {name}", who.station),
                    AuthorityAction::Release => format!("command authority for {name} released"),
                    _ => String::new(),
                };
                (Reply::Ok { detail: Some(detail) }, true, prev.map(|h| format!("{} at {}", h.username, h.station)))
            }
            Err(e) => (Reply::Error { code: "authority".into(), message: e.to_string() }, false, None),
        };
        self.audit(
            "authority",
            who,
            aircraft,
            json!({ "request": policy::authority_name(&action), "tier": tier, "ok": ok, "reason": reason, "previous_holder": previous,
                    "detail": match &reply { Reply::Ok { detail } => detail.clone(), Reply::Error { message, .. } => Some(message.clone()), _ => None } }),
        );
        Outcome { reply, notices }
    }

    /// Requests, offers and their answers, and the payload authority.
    fn transfer_authority(&self, who: &Requester, aircraft: u8, action: AuthorityAction, tier: u8, name: &str) -> Outcome {
        use skywin_proto::api::TransferKind;
        let mut notices = vec![];
        let res: Result<String, String> = match &action {
            AuthorityAction::Request => {
                let r = self.authority.lock().unwrap().request(aircraft, &who.station, &who.username, &who.session);
                r.map(|_| {
                    if let Some(h) = self.authority.lock().unwrap().holder(aircraft) {
                        notices.push(Notice {
                            target: NoticeTarget::Session(h.session.clone()),
                            level: 2,
                            text: format!("{} at {} asks for command authority of {name}. Accept or decline on the Fly tab.", who.username, who.station),
                        });
                    }
                    format!("asked for command authority of {name}")
                })
                .map_err(|e| e.to_string())
            }
            AuthorityAction::Offer { to_station } => {
                let r = self.authority.lock().unwrap().offer(aircraft, &who.station, &who.username, &who.session, to_station);
                r.map(|_| {
                    notices.push(Notice {
                        target: NoticeTarget::Station(to_station.clone()),
                        level: 2,
                        text: format!("{} at {} offers you command authority of {name}. Accept or decline on the Fly tab.", who.username, who.station),
                    });
                    format!("offered command authority of {name} to {to_station}")
                })
                .map_err(|e| e.to_string())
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
                        text: format!("Command authority of {name} moved from {} to {} at {}.", prev.station, next.username, next.station),
                    });
                    format!("{} at {} now holds command authority of {name}", next.username, next.station)
                })
                .map_err(|e| e.to_string())
            }
            AuthorityAction::Decline => {
                let r = self.authority.lock().unwrap().decline(aircraft, &who.station, &who.username);
                r.map(|t| {
                    if t.from_session != who.session {
                        notices.push(Notice {
                            target: NoticeTarget::Session(t.from_session.clone()),
                            level: 3,
                            text: format!("{} at {} declined the authority transfer for {name}.", who.username, who.station),
                        });
                    }
                    "transfer declined".into()
                })
                .map_err(|e| e.to_string())
            }
            AuthorityAction::ClaimPayload => {
                let mut p = self.payload_authority.lock().unwrap();
                // The commander may always take the payload; it is not flight-critical.
                let prev = if who.roles.contains(&Role::Commander) {
                    p.take_over(aircraft, &who.station, &who.username, &who.session)
                } else {
                    match p.claim(aircraft, &who.station, &who.username, &who.session) {
                        Ok(()) => None,
                        Err(e) => return Outcome { reply: Reply::Error { code: "authority".into(), message: e.to_string().replace("command authority", "camera authority") }, notices },
                    }
                };
                if let Some(h) = prev {
                    notices.push(Notice {
                        target: NoticeTarget::Session(h.session),
                        level: 2,
                        text: format!("{} at {} took camera control of {name}.", who.username, who.station),
                    });
                }
                Ok(format!("{} controls the camera of {name}", who.station))
            }
            AuthorityAction::ReleasePayload => self
                .payload_authority
                .lock()
                .unwrap()
                .release(aircraft, &who.station, &who.username, false)
                .map(|_| format!("camera control of {name} released"))
                .map_err(|e| e.to_string().replace("command authority", "camera authority")),
            _ => unreachable!("only transfer and payload actions"),
        };
        let ok = res.is_ok();
        let reply = match res {
            Ok(d) => Reply::Ok { detail: Some(d) },
            Err(m) => Reply::Error { code: "authority".into(), message: m },
        };
        self.audit(
            "authority",
            who,
            aircraft,
            json!({ "request": policy::authority_name(&action), "params": action, "tier": tier, "ok": ok,
                    "detail": match &reply { Reply::Ok { detail } => detail.clone(), Reply::Error { message, .. } => Some(message.clone()), _ => None } }),
        );
        Outcome { reply, notices }
    }

    /// Camera and gimbal commands: payload role, payload authority, tier 1, acknowledged.
    pub async fn payload(&self, who: &Requester, aircraft: u8, cmd: PayloadCommand) -> Outcome {
        let refuse = |outcome: CommandOutcome, detail: String| {
            self.audit("payload", who, aircraft, json!({ "request": cmd.name(), "params": cmd, "result": outcome, "detail": detail }));
            Outcome::from(result(outcome, detail))
        };
        if !allowed(&who.roles, Action::Payload) {
            return refuse(CommandOutcome::NotPermitted, format!("your role ({}) may not control the camera", who.actor().roles));
        }
        let Some((_, connected, name)) = self.vehicle(aircraft) else {
            return refuse(CommandOutcome::NotConnected, "aircraft not known".into());
        };
        if !connected {
            return refuse(CommandOutcome::NotConnected, format!("{name} is not connected"));
        }
        if !self.payload_authority.lock().unwrap().holds(aircraft, &who.station, &who.username) {
            let holder = self.payload_authority.lock().unwrap().holder(aircraft).cloned();
            return refuse(
                CommandOutcome::NoAuthority,
                match holder {
                    Some(h) => format!("camera control of {name} is held by {} at {}", h.username, h.station),
                    None => format!("take camera control of {name} first"),
                },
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
            json!({ "request": cmd.name(), "params": cmd, "tier": 1, "result": outcome, "detail": detail, "link": link, "attempts": attempts }),
        );
        result(outcome, detail).into()
    }

    async fn execute(&self, who: &Requester, aircraft: u8, cmd: FlightCommand, tier: u8, reason: Option<String>) -> Outcome {
        let Some((v, _, name)) = self.vehicle(aircraft) else {
            return result(CommandOutcome::NotConnected, "aircraft not known").into();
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
        self.audit(
            "command",
            who,
            aircraft,
            json!({ "request": cmd.name(), "params": cmd, "tier": tier, "reason": reason, "result": outcome,
                    "detail": detail, "link": link, "attempts": attempts, "elapsed_ms": rtt_ms }),
        );
        if let Some(h) = self.hooks() {
            h.result(aircraft, who, &cmd, outcome, &detail);
        }
        let mut notices = vec![];
        if tier >= 3 {
            notices.push(Notice {
                target: NoticeTarget::Role(Role::Commander),
                level: 1,
                text: format!(
                    "{} at {} sent {} to {name} ({:?}): {}",
                    who.username,
                    who.station,
                    cmd.name().replace('_', " "),
                    outcome,
                    reason.unwrap_or_default()
                ),
            });
        }
        Outcome { reply: result(outcome, detail), notices }
    }

    /// Send and wait for the matching COMMAND_ACK. Returns outcome, detail, link and attempts.
    async fn send_and_wait(&self, aircraft: u8, mut data: COMMAND_LONG_DATA) -> (CommandOutcome, String, Option<String>, u8) {
        let mut rx = self.acks.subscribe();
        let p = &self.ack_policy;
        let rtt = self.links.rtt_ms(aircraft).unwrap_or(0.0);
        let per_try = Duration::from_millis((3.0 * rtt) as u64).clamp(p.min_timeout, p.max_timeout);
        let mut link = None;
        for attempt in 0..=p.retries {
            data.confirmation = attempt;
            match self.links.send_to(aircraft, &MavMessage::COMMAND_LONG(data.clone())) {
                Some(l) => link = Some(l),
                None => return (CommandOutcome::NotConnected, "no link currently reaches the aircraft".into(), link, attempt),
            }
            let mut deadline = tokio::time::Instant::now() + per_try;
            loop {
                match tokio::time::timeout_at(deadline, rx.recv()).await {
                    Err(_) => break, // this attempt timed out
                    Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                    Ok(Err(broadcast::error::RecvError::Closed)) => {
                        return (CommandOutcome::TimedOut, "acknowledgement channel closed".into(), link, attempt + 1)
                    }
                    Ok(Ok(ack)) if ack.system_id == aircraft && ack.command == data.command => {
                        let n = attempt + 1;
                        return match ack.result {
                            MavResult::MAV_RESULT_ACCEPTED => (CommandOutcome::Accepted, "accepted by the aircraft".into(), link, n),
                            MavResult::MAV_RESULT_IN_PROGRESS => {
                                deadline = tokio::time::Instant::now() + p.in_progress_wait;
                                continue;
                            }
                            MavResult::MAV_RESULT_DENIED | MavResult::MAV_RESULT_TEMPORARILY_REJECTED => (
                                CommandOutcome::VehicleDenied,
                                format!("refused by the aircraft ({}); see its message", short(&ack.result)),
                                link,
                                n,
                            ),
                            other => (CommandOutcome::VehicleFailed, format!("aircraft answered {}", short(&other)), link, n),
                        };
                    }
                    Ok(Ok(_)) => continue,
                }
            }
        }
        (
            CommandOutcome::TimedOut,
            format!("no acknowledgement after {} attempts", p.retries as u32 + 1),
            link,
            p.retries + 1,
        )
    }
}

fn short(r: &MavResult) -> String {
    format!("{r:?}").trim_start_matches("MAV_RESULT_").to_lowercase().replace('_', " ")
}

fn kind_of(req: &Request) -> &'static str {
    match req {
        Request::Command(_) => "command",
        Request::Authority(_) => "authority",
    }
}

fn params_of(req: &Request) -> serde_json::Value {
    match req {
        Request::Command(c) => serde_json::to_value(c).unwrap_or_default(),
        Request::Authority(a) => serde_json::to_value(a).unwrap_or_default(),
    }
}
