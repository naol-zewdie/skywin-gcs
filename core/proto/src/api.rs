//! Client <-> core WebSocket schema (schema version [`crate::SCHEMA_VERSION`]).
//!
//! * Clients send [`ClientMsg`]; every request carries a `req_id` and gets exactly one reply
//!   with the same `req_id` (never fire-and-forget).
//! * The core pushes [`ServerMsg::Snapshot`] at 10 Hz and alert changes immediately.
//!
//! TypeScript types for the clients are generated from these definitions by ts-rs.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

// ---------------------------------------------------------------------------------------------
// Roles, commands, modes
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum Role {
    Pilot,
    Payload,
    Commander,
    Observer,
    Admin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum FlightMode {
    Manual,
    Stabilized,
    Acro,
    Altitude,
    Position,
    Offboard,
    Ready,
    Takeoff,
    Hold,
    Mission,
    Return,
    Land,
    Termination,
    Unknown,
}

/// A flight command a station can request. The core maps it to MAVLink.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum FlightCommand {
    Arm,
    /// Normal disarm; refused by the core while the aircraft is airborne.
    Disarm,
    Takeoff { altitude_m: f32 },
    Land,
    ReturnToLaunch,
    Hold,
    /// Start (or continue) the mission loaded on the aircraft.
    StartMission,
    SetMode { mode: FlightMode },
    /// Disarm regardless of state (motors stop in flight). Tier 3.
    ForceDisarm,
    /// Flight termination (PX4 kills outputs / deploys parachute). Tier 3.
    FlightTermination,
}

impl FlightCommand {
    /// Stable name used in tiers.yaml and the audit log.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Arm => "arm",
            Self::Disarm => "disarm",
            Self::Takeoff { .. } => "takeoff",
            Self::Land => "land",
            Self::ReturnToLaunch => "return_to_launch",
            Self::Hold => "hold",
            Self::StartMission => "start_mission",
            Self::SetMode { .. } => "set_mode",
            Self::ForceDisarm => "force_disarm",
            Self::FlightTermination => "flight_termination",
        }
    }

    /// Dangerous commands: tier 3 and only pilot/commander (permission matrix).
    pub fn is_dangerous(&self) -> bool {
        matches!(self, Self::ForceDisarm | Self::FlightTermination)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum AuthorityAction {
    /// Take authority when nobody holds it.
    Claim,
    /// Give it up (only on the ground, disarmed).
    Release,
    /// Commander emergency take-over. Tier 3, reason required, holder alerted.
    TakeOver,
}

// ---------------------------------------------------------------------------------------------
// Client -> core
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum ClientMsg {
    Login { req_id: u32, username: String, password: String, station: String },
    /// Resume an existing session after a reconnect (keeps authority within the grace period).
    Resume { req_id: u32, token: String },
    Logout { req_id: u32 },
    Command { req_id: u32, aircraft: u8, command: FlightCommand },
    Authority { req_id: u32, aircraft: u8, action: AuthorityAction },
    /// Confirm a pending tier 2/3 request. Tier 3 requires `reason`.
    Confirm { req_id: u32, token: String, reason: Option<String> },
    Cancel { req_id: u32, token: String },
    AckAlert { req_id: u32, alert_id: u32 },
    Ping { req_id: u32 },
}

impl ClientMsg {
    pub fn req_id(&self) -> u32 {
        match self {
            Self::Login { req_id, .. }
            | Self::Resume { req_id, .. }
            | Self::Logout { req_id }
            | Self::Command { req_id, .. }
            | Self::Authority { req_id, .. }
            | Self::Confirm { req_id, .. }
            | Self::Cancel { req_id, .. }
            | Self::AckAlert { req_id, .. }
            | Self::Ping { req_id } => *req_id,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Core -> client
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionInfo {
    pub token: String,
    pub username: String,
    pub display_name: String,
    pub roles: Vec<Role>,
    pub station: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CommandOutcome {
    /// COMMAND_ACK MAV_RESULT_ACCEPTED.
    Accepted,
    /// The vehicle refused (DENIED / TEMPORARILY_REJECTED).
    VehicleDenied,
    /// The vehicle tried and failed, or does not support it.
    VehicleFailed,
    /// No acknowledgement after all retries.
    TimedOut,
    /// The core refused: role not allowed.
    NotPermitted,
    /// The core refused: this station does not hold command authority.
    NoAuthority,
    /// The core refused: not valid in the current state (e.g. disarm in flight).
    Invalid,
    /// The aircraft is not connected (no fresh heartbeat).
    NotConnected,
    /// Confirmation token unknown, expired or not yours.
    ConfirmationExpired,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ConfirmRequest {
    pub token: String,
    pub tier: u8,
    /// What will happen, in plain language ("Return home at 30 m, about 1 min").
    pub effect: String,
    /// Consequence shown in red for tier 3.
    pub warning: Option<String>,
    pub reason_required: bool,
    #[ts(type = "number")]
    pub expires_in_ms: u64,
    /// Tier 3 UI must make the operator hold the control this long.
    #[ts(type = "number")]
    pub hold_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "status", rename_all = "snake_case")]
#[ts(export)]
pub enum Reply {
    Ok { detail: Option<String> },
    LoggedIn { session: SessionInfo },
    ConfirmRequired { confirm: ConfirmRequest },
    CommandResult { outcome: CommandOutcome, detail: String },
    Error { code: String, message: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum ServerMsg {
    Hello { schema_version: u32, core_version: String, station_name: String },
    Reply { req_id: u32, reply: Reply },
    Snapshot { snapshot: Snapshot },
    Alerts { alerts: Vec<Alert>, log: Vec<LogEntry> },
    /// Something happened that this session must know now (e.g. authority taken over).
    Notice { level: u8, text: String },
}

// ---------------------------------------------------------------------------------------------
// State snapshot
// ---------------------------------------------------------------------------------------------

/// Snapshot of everything the core knows, published at 10 Hz.
#[derive(Debug, Clone, Serialize, Deserialize, TS, Default)]
#[ts(export)]
pub struct Snapshot {
    #[ts(type = "number")]
    pub t_utc_ms: u64,
    pub aircraft: Vec<AircraftState>,
    pub links: Vec<LinkStatus>,
}

/// Age in ms of a group of values. `null` = never received. Clients grey values older than
/// `stale_after_ms` and show their age (safety principle 3: stale is never shown as current).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, TS, Default, PartialEq)]
#[ts(export)]
pub struct Freshness {
    #[ts(type = "number | null")]
    pub age_ms: Option<u64>,
    pub stale: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, Default)]
#[ts(export)]
pub struct AircraftState {
    pub system_id: u8,
    pub name: String,
    pub connected: bool,
    pub autopilot: String,
    pub vehicle_type: String,

    pub heartbeat: Freshness,
    pub mode: Option<FlightMode>,
    pub armed: Option<bool>,
    pub system_status: Option<String>,
    pub landed: Option<LandedState>,

    pub position: Freshness,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub alt_amsl_m: Option<f32>,
    pub alt_rel_m: Option<f32>,
    pub heading_deg: Option<f32>,
    pub vn_ms: Option<f32>,
    pub ve_ms: Option<f32>,
    pub vd_ms: Option<f32>,

    pub attitude: Freshness,
    pub roll_deg: Option<f32>,
    pub pitch_deg: Option<f32>,
    pub yaw_deg: Option<f32>,

    pub hud: Freshness,
    pub airspeed_ms: Option<f32>,
    pub groundspeed_ms: Option<f32>,
    pub climb_ms: Option<f32>,
    pub throttle_pct: Option<f32>,

    pub battery: Freshness,
    pub battery_v: Option<f32>,
    pub battery_a: Option<f32>,
    pub battery_pct: Option<f32>,
    pub cell_spread_v: Option<f32>,

    pub gps: Freshness,
    pub gps_fix: Option<String>,
    pub gps_fix_ok: Option<bool>,
    pub satellites: Option<u8>,
    pub hdop: Option<f32>,

    pub health: Freshness,
    pub sensors: Vec<SensorHealth>,

    pub home: Option<Home>,
    pub distance_home_m: Option<f32>,

    /// Link the core currently uses to send to this aircraft.
    pub active_link: Option<String>,
    pub authority: Option<AuthorityHolder>,
    /// Last few positions (lat, lon) for the track line, oldest first.
    pub track: Vec<[f64; 2]>,
    /// Aircraft boot time of the newest position (recorded next to UTC for FlightLens).
    #[ts(type = "number | null")]
    pub time_boot_ms: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum LandedState {
    OnGround,
    Takeoff,
    InAir,
    Landing,
    Undefined,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SensorHealth {
    pub name: String,
    pub present: bool,
    pub enabled: bool,
    pub healthy: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Home {
    pub lat: f64,
    pub lon: f64,
    pub alt_amsl_m: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct AuthorityHolder {
    pub station: String,
    pub username: String,
    /// The holder's client is disconnected; authority is kept until the grace period ends.
    pub disconnected: bool,
    #[ts(type = "number | null")]
    pub grace_left_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum LinkState {
    Up,
    Degraded,
    Down,
    /// Never received anything.
    Waiting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum LinkRole {
    Primary,
    Backup,
    /// External tool (e.g. QGroundControl in maintenance mode), routed and filtered.
    External,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LinkStatus {
    pub name: String,
    pub role: LinkRole,
    pub kind: String,
    pub state: LinkState,
    pub loss_pct: Option<f32>,
    pub latency_ms: Option<f32>,
    pub rssi: Option<u8>,
    #[ts(type = "number")]
    pub rx_packets: u64,
    #[ts(type = "number")]
    pub tx_packets: u64,
    #[ts(type = "number | null")]
    pub last_rx_age_ms: Option<u64>,
    pub error: Option<String>,
}

// ---------------------------------------------------------------------------------------------
// Alerts
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct Alert {
    pub id: u32,
    /// De-duplication key, e.g. "battery_critical:1".
    pub key: String,
    /// 1 critical, 2 warning, 3 caution (4 info goes to the log only).
    pub level: u8,
    pub aircraft: Option<u8>,
    pub title: String,
    /// Recommended action, always present.
    pub action: String,
    /// Raw source (PX4 STATUSTEXT, measured value), shown on click.
    pub raw: Option<String>,
    pub count: u32,
    #[ts(type = "number")]
    pub first_utc_ms: u64,
    #[ts(type = "number")]
    pub last_utc_ms: u64,
    /// The condition still holds.
    pub active: bool,
    pub acknowledged: bool,
    pub acknowledged_by: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct LogEntry {
    #[ts(type = "number")]
    pub t_utc_ms: u64,
    pub level: u8,
    pub aircraft: Option<u8>,
    pub text: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_messages_use_tagged_json() {
        let m: ClientMsg = serde_json::from_str(
            r#"{"type":"command","req_id":3,"aircraft":1,"command":{"kind":"takeoff","altitude_m":20}}"#,
        )
        .unwrap();
        assert_eq!(m.req_id(), 3);
        match m {
            ClientMsg::Command { command: FlightCommand::Takeoff { altitude_m }, .. } => {
                assert_eq!(altitude_m, 20.0)
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn reply_serialises_with_status_tag() {
        let s = serde_json::to_string(&ServerMsg::Reply {
            req_id: 9,
            reply: Reply::CommandResult { outcome: CommandOutcome::NoAuthority, detail: "x".into() },
        })
        .unwrap();
        assert!(s.contains(r#""type":"reply""#) && s.contains(r#""status":"command_result""#));
        assert!(s.contains(r#""outcome":"no_authority""#));
    }
}
