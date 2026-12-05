//! Client <-> core WebSocket schema (schema version [`crate::SCHEMA_VERSION`]).
//!
//! * Clients send [`ClientMsg`]; every request carries a `req_id` and gets exactly one reply
//!   with the same `req_id` (never fire-and-forget).
//! * The core pushes [`ServerMsg::Snapshot`] at 10 Hz and alert changes immediately.
//!
//! TypeScript types for the clients are generated from these definitions by ts-rs.

use serde::{Deserialize, Serialize};
use ts_rs::TS;
pub use crate::text::Text;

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
    /// Ask the holder for authority. Tier 2.
    Request,
    /// Holder offers authority to a named station. Tier 2.
    Offer { to_station: String },
    /// Accept the pending request (holder) or offer (named station). Tier 2.
    Accept,
    /// Decline or withdraw the pending request or offer. Tier 1.
    Decline,
    /// Camera and gimbal authority, separate from flight authority (plan section 8).
    ClaimPayload,
    ReleasePayload,
}

/// Camera and gimbal commands (payload authority, payload or commander role). Tier 1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum PayloadCommand {
    /// Gimbal angles in degrees: pitch (negative = down), yaw relative to the aircraft nose.
    Point { pitch_deg: f32, yaw_deg: f32 },
    /// Straight ahead, level.
    Center,
    /// Straight down (nadir).
    LookDown,
    TakePhoto,
    StartRecording,
    StopRecording,
}

impl PayloadCommand {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Point { .. } => "gimbal_point",
            Self::Center => "gimbal_center",
            Self::LookDown => "gimbal_look_down",
            Self::TakePhoto => "take_photo",
            Self::StartRecording => "start_recording",
            Self::StopRecording => "stop_recording",
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Client -> core
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum ClientMsg {
    /// `max_rate_hz` caps snapshot updates for this connection (remote viewers over Starlink).
    Login { req_id: u32, username: String, password: String, station: String, #[serde(default)] max_rate_hz: Option<f32> },
    /// Resume an existing session after a reconnect (keeps authority within the grace period).
    Resume { req_id: u32, token: String },
    Logout { req_id: u32 },
    Command { req_id: u32, aircraft: u8, command: FlightCommand },
    Authority { req_id: u32, aircraft: u8, action: AuthorityAction },
    Payload { req_id: u32, aircraft: u8, command: PayloadCommand },
    /// Mark a point of interest on the map (shown on every station).
    AddPoi { req_id: u32, aircraft: u8, lat: f64, lon: f64, name: String },
    RemovePoi { req_id: u32, id: u32 },
    /// Click-to-geolocate (VI-03): the ground point under a point of the video frame, given
    /// as fractions of the frame (`u` from the left, `v` from the top, 0..1). Read-only.
    Geolocate { req_id: u32, aircraft: u8, u: f64, v: f64 },
    /// Live view (VI-01): a WebRTC SDP offer with one receive-only video track, complete
    /// (no trickled candidates). Answered with `video_answer`. Read-only.
    VideoOffer { req_id: u32, aircraft: u8, sdp: String },
    /// Bookmark the video now (VI-04): time, frame, footprint and frame centre, with an
    /// optional note and tag. Pilot, payload and commander.
    AddBookmark { req_id: u32, aircraft: u8, note: String, tag: Option<String> },
    /// Confirm a pending tier 2/3 request. Tier 3 requires `reason`.
    Confirm { req_id: u32, token: String, reason: Option<String> },
    Cancel { req_id: u32, token: String },
    AckAlert { req_id: u32, alert_id: u32 },
    Ping { req_id: u32 },

    // Phase 2: missions, procedures, records.
    /// Mission templates and procedures available on this station.
    ListTemplates { req_id: u32 },
    /// Generate and validate a mission from a template (nothing is sent to the aircraft).
    PlanMission { req_id: u32, aircraft: u8, request: MissionRequest },
    /// Upload a planned mission and read it back to verify it. Tier 2.
    UploadMission { req_id: u32, aircraft: u8, mission_id: String },
    /// Start a guided procedure; creates the mission record.
    StartProcedure { req_id: u32, aircraft: u8, procedure: String, mission_id: Option<String> },
    /// Complete a manual, value, sign-off (tier 2) or action step.
    CompleteStep { req_id: u32, aircraft: u8, step: String, value: Option<f64> },
    /// Override a pending or failed step. Override role only, tier 3, reason required.
    OverrideStep { req_id: u32, aircraft: u8, step: String },
    /// Close the record with its outcome (post-flight). Tier 2.
    CloseRecord { req_id: u32, aircraft: u8, outcome: MissionOutcome, reason: Option<String> },
    ListRecords { req_id: u32 },
    GetRecord { req_id: u32, record_id: String },

    // Phase 3: fleet and maintenance.
    GetFleet { req_id: u32 },
    /// Record a maintenance item as done (resets its counter). Commander or admin.
    MaintenanceDone { req_id: u32, aircraft: String, item: String, note: Option<String> },
    /// Take an aircraft out of service, or return it. Commander or admin.
    SetInMaintenance { req_id: u32, aircraft: String, in_maintenance: bool, note: Option<String> },
    /// MAVLink signing keys held by this station (admin; SE-03). Ids only, never keys.
    SigningKeys { req_id: u32 },
    /// Generate the first key for an aircraft (admin). It waits as pending until loaded.
    GenerateKey { req_id: u32, aircraft: u8 },
    /// Generate a new key to replace the active one (admin), for one aircraft or, with
    /// `aircraft` null, every aircraft with a key (for example after a lost laptop).
    RotateKey { req_id: u32, aircraft: Option<u8>, reason: String },
    /// Load the pending key onto the aircraft, or confirm by hand that it is loaded (admin;
    /// through the command service, tier 3).
    Signing { req_id: u32, aircraft: u8, action: SigningAction },
}

/// Signing actions that reach the aircraft or change which key the station signs with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum SigningAction {
    /// Send the pending key to the aircraft (SETUP_SIGNING). On the ground and disarmed only.
    LoadKey,
    /// Make the pending key active without seeing the aircraft sign with it (for an aircraft
    /// that does not sign its own messages). On the ground and disarmed only.
    ConfirmKeyLoaded,
}

impl SigningAction {
    pub fn name(&self) -> &'static str {
        match self {
            Self::LoadKey => "load_key",
            Self::ConfirmKeyLoaded => "confirm_key_loaded",
        }
    }
}

/// One signing key, without the key itself.
#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct SigningKeyMeta {
    /// First 8 bytes of the key's SHA-256, in hex.
    pub id: String,
    #[ts(type = "number")]
    pub created_utc_ms: u64,
    pub created_by: String,
    /// When the aircraft was seen holding it, or an admin confirmed it.
    #[ts(type = "number | null")]
    pub loaded_utc_ms: Option<u64>,
    /// Why it replaces the previous key (rotation).
    pub reason: Option<String>,
}

/// A key no longer in use.
#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct SigningKeyRetired {
    pub key: SigningKeyMeta,
    #[ts(type = "number")]
    pub ended_utc_ms: u64,
    /// "replaced" (was active) or "discarded" (was pending, never loaded).
    pub ended: String,
    pub end_reason: Option<String>,
}

/// One aircraft's keys at this station.
#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct SigningKeyInfo {
    pub aircraft: u8,
    pub name: String,
    pub active: Option<SigningKeyMeta>,
    pub pending: Option<SigningKeyMeta>,
    pub history: Vec<SigningKeyRetired>,
}

impl Reply {
    /// Done, with an optional translatable detail.
    pub fn ok(detail: Option<Text>) -> Self {
        Reply::Ok { detail: detail.as_ref().map(Text::render), detail_tr: detail }
    }

    pub fn error(code: &str, message: impl Into<Text>) -> Self {
        let m: Text = message.into();
        Reply::Error { code: code.into(), message: m.render(), message_tr: Some(m) }
    }

    pub fn result(outcome: CommandOutcome, detail: impl Into<Text>) -> Self {
        let d: Text = detail.into();
        Reply::CommandResult { outcome, detail: d.render(), detail_tr: Some(d) }
    }
}

impl ServerMsg {
    pub fn notice(level: u8, text: Text) -> Self {
        ServerMsg::Notice { level, text: text.render(), text_tr: Some(text) }
    }
}

impl ClientMsg {
    pub fn req_id(&self) -> u32 {
        match self {
            Self::Login { req_id, .. }
            | Self::Resume { req_id, .. }
            | Self::Logout { req_id }
            | Self::Command { req_id, .. }
            | Self::Authority { req_id, .. }
            | Self::Payload { req_id, .. }
            | Self::SigningKeys { req_id }
            | Self::GenerateKey { req_id, .. }
            | Self::RotateKey { req_id, .. }
            | Self::Signing { req_id, .. }
            | Self::AddPoi { req_id, .. }
            | Self::RemovePoi { req_id, .. }
            | Self::Geolocate { req_id, .. }
            | Self::VideoOffer { req_id, .. }
            | Self::AddBookmark { req_id, .. }
            | Self::Confirm { req_id, .. }
            | Self::Cancel { req_id, .. }
            | Self::AckAlert { req_id, .. }
            | Self::Ping { req_id }
            | Self::ListTemplates { req_id }
            | Self::PlanMission { req_id, .. }
            | Self::UploadMission { req_id, .. }
            | Self::StartProcedure { req_id, .. }
            | Self::CompleteStep { req_id, .. }
            | Self::OverrideStep { req_id, .. }
            | Self::CloseRecord { req_id, .. }
            | Self::ListRecords { req_id }
            | Self::GetRecord { req_id, .. }
            | Self::GetFleet { req_id }
            | Self::MaintenanceDone { req_id, .. }
            | Self::SetInMaintenance { req_id, .. } => *req_id,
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
    /// `effect` and `warning` as translatable text (NF-07).
    #[serde(default)]
    pub effect_tr: Text,
    #[serde(default)]
    pub warning_tr: Option<Text>,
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
    /// `*_tr` fields carry the same text as a translatable [`Text`] (NF-07).
    Ok {
        detail: Option<String>,
        #[serde(default)]
        detail_tr: Option<Text>,
    },
    LoggedIn { session: SessionInfo },
    ConfirmRequired { confirm: Box<ConfirmRequest> },
    CommandResult {
        outcome: CommandOutcome,
        detail: String,
        #[serde(default)]
        detail_tr: Option<Text>,
    },
    Error {
        code: String,
        message: String,
        #[serde(default)]
        message_tr: Option<Text>,
    },
    Templates { templates: Vec<TemplateInfo>, procedures: Vec<ProcedureInfo> },
    MissionPlanned { plan: Box<MissionPlan>, validation: ValidationReport },
    Records { records: Vec<RecordListItem> },
    Record { record: Box<RecordSummary> },
    Fleet { aircraft: Vec<FleetAircraft>, batteries: Vec<BatteryInfo>, flightlens: Option<String> },
    /// `source`: where the camera pose came from, "klv" or "telemetry".
    Geolocated { point: GeoPoint, source: String },
    /// The core's SDP answer to `video_offer`.
    VideoAnswer { sdp: String },
    Bookmarked { bookmark: Box<Bookmark> },
    /// Signing keys held by this station (`signing` false: the station does not sign).
    SigningKeys { signing: bool, keys: Vec<SigningKeyInfo> },
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum ServerMsg {
    Hello {
        schema_version: u32,
        core_version: String,
        station_name: String,
        /// Offline map areas installed on this station (NF-05).
        #[serde(default)]
        maps: Vec<MapArea>,
    },
    Reply { req_id: u32, reply: Reply },
    Snapshot { snapshot: Snapshot },
    Alerts { alerts: Vec<Alert>, log: Vec<LogEntry> },
    /// Something happened that this session must know now (e.g. authority taken over).
    Notice {
        level: u8,
        text: String,
        #[serde(default)]
        text_tr: Option<Text>,
    },
}

/// An offline map area installed on the station. Its tiles are at `/maps/{area}/{z}/{x}/{y}`.
#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct MapArea {
    pub area: String,
    pub name: String,
    pub version: String,
    /// West, south, east, north in degrees.
    pub bounds: [f64; 4],
    pub min_zoom: u8,
    pub max_zoom: u8,
    pub attribution: String,
    /// The package has elevation, used for terrain clearance.
    pub elevation: bool,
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
    /// Points of interest marked on any station.
    pub pois: Vec<Poi>,
    /// Delivery of records, logs and the audit log to the operations server (`None` = this
    /// station has no operations server configured).
    pub ops_sync: Option<OpsSyncStatus>,
}

/// How far this station's data has reached the operations server. Flying never waits on it.
#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq, Default)]
#[ts(export)]
pub struct OpsSyncStatus {
    pub url: String,
    /// `None` until the first attempt.
    pub reachable: Option<bool>,
    /// Closed records the server does not fully have yet (record, analysis or log).
    pub pending_records: u32,
    /// Audit entries the server does not have yet; `None` = not known.
    #[ts(type = "number | null")]
    pub audit_behind: Option<u64>,
    #[ts(type = "number | null")]
    pub last_ok_utc_ms: Option<u64>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct Poi {
    pub id: u32,
    pub aircraft: u8,
    pub lat: f64,
    pub lon: f64,
    pub name: String,
    pub by: String,
    #[ts(type = "number")]
    pub t_utc_ms: u64,
}

/// A point on the ground found from the video, with the radius that holds the true position
/// with 95% probability.
#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct GeoPoint {
    pub lat: f64,
    pub lon: f64,
    pub alt_m: f32,
    pub slant_range_m: f32,
    pub accuracy_m: f32,
}

/// A moment in the video worth coming back to (VI-04).
#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct Bookmark {
    pub id: u32,
    pub aircraft: u8,
    #[ts(type = "number")]
    pub t_utc_ms: u64,
    /// Presentation time (90 kHz) of the frame on screen when it was made; null without video.
    #[ts(type = "number | null")]
    pub pts: Option<u64>,
    /// "user at station".
    pub by: String,
    pub note: String,
    pub tag: Option<String>,
    /// Frame centre on the ground, when there was one.
    pub center: Option<GeoPoint>,
    /// Footprint corners (top left, top right, bottom right, bottom left); null where a
    /// corner does not reach the ground.
    pub footprint: Vec<Option<[f64; 2]>>,
    /// "klv", "telemetry" or null.
    pub pose_source: Option<String>,
}

/// Values from the payload's KLV metadata for the video readout. Unknown stays `null`.
#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq, Default)]
#[ts(export)]
pub struct KlvReadout {
    /// The payload's own time stamp.
    #[ts(type = "number | null")]
    pub utc_ms: Option<u64>,
    pub platform: Option<String>,
    pub mission: Option<String>,
    pub sensor_alt_m: Option<f32>,
    pub rel_azimuth_deg: Option<f32>,
    pub rel_elevation_deg: Option<f32>,
    pub hfov_deg: Option<f32>,
    pub vfov_deg: Option<f32>,
    pub slant_range_m: Option<f32>,
    pub target_width_m: Option<f32>,
}

/// The aircraft's video link and what the camera sees (plan section 9).
#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq, Default)]
#[ts(export)]
pub struct VideoState {
    /// Age of the newest video packet; stale after 2 s. `age_ms` null: nothing received yet.
    pub freshness: Freshness,
    /// "h264", "h265" or another stream type; null until the stream announces it.
    pub codec: Option<String>,
    pub kbps: f32,
    #[ts(type = "number")]
    pub frames: u64,
    /// Lost transport packets and undecodable KLV packets.
    #[ts(type = "number")]
    pub errors: u64,
    /// The stream carries KLV metadata.
    pub klv: bool,
    pub recording: bool,
    /// Browsers receiving the live view.
    pub viewers: u32,
    /// Of those, viewers getting key frames only because their link loses packets (VI-05).
    pub viewers_slow: u32,
    /// Bookmarks of the current recording (or since the core started, when not recording).
    pub bookmarks: Vec<Bookmark>,
    /// Where the camera pose comes from: "klv" (fresh metadata), "telemetry" (aircraft and
    /// gimbal, less accurate) or null (no pose: no footprint, no geolocation).
    pub pose_source: Option<String>,
    /// Ground under the image corners, top-left, top-right, bottom-right, bottom-left, as
    /// [lat, lon]; a corner above the horizon is null. Empty without a pose.
    pub footprint: Vec<Option<[f64; 2]>>,
    /// Ground under the frame centre.
    pub center: Option<GeoPoint>,
    /// Why there is no centre point (near the horizon, no terrain data), when there is a pose.
    pub center_problem: Option<String>,
    pub readout: Option<KlvReadout>,
}

/// MAVLink message signing for one aircraft (SE-03).
#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq, Default)]
#[ts(export)]
pub struct SigningState {
    /// Id of the key this station signs with (a hash prefix, never the key). `null`: no key,
    /// frames to this aircraft go unsigned.
    pub key_id: Option<String>,
    /// A new key generated but not yet seen on the aircraft.
    pub pending_key_id: Option<String>,
    /// Frames from the aircraft over the last 10 s: with a valid signature, with a signature
    /// that fails (another key, or a replay), and without one.
    pub valid: u32,
    pub invalid: u32,
    pub unsigned: u32,
    /// The aircraft's MAV_SIGN_CFG: 0 signing off, 1 on except over USB, 2 always. `null`
    /// until read.
    pub enforce: Option<u8>,
}

/// The frame a gimbal reports its yaw in (GIMBAL_DEVICE_ATTITUDE_STATUS flags).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, TS, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GimbalYawFrame {
    /// Relative to the aircraft heading (the nose).
    Vehicle,
    /// Relative to north.
    Earth,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq, Default)]
#[ts(export)]
pub struct GimbalState {
    pub pitch_deg: Option<f32>,
    /// Yaw in the frame `yaw_frame` names: from the aircraft nose, or from north.
    pub yaw_deg: Option<f32>,
    /// What `yaw_deg` is measured from, from the gimbal's own flags. `null` when the flags
    /// contradict each other (both frames set); the camera pose is then unknown.
    pub yaw_frame: Option<GimbalYawFrame>,
    pub recording: bool,
    pub photos: u32,
    pub freshness: Freshness,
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
    /// Camera and gimbal authority (usually the payload station).
    pub payload_authority: Option<AuthorityHolder>,
    pub gimbal: Option<GimbalState>,
    /// MAVLink signing (SE-03), when the station signs. `null` when signing is not configured.
    pub signing: Option<SigningState>,
    /// Video from this aircraft's payload, when the station receives it (`video:` config).
    pub video: Option<VideoState>,
    /// Last few positions (lat, lon) for the track line, oldest first.
    pub track: Vec<[f64; 2]>,
    /// Aircraft boot time of the newest position (recorded next to UTC for FlightLens).
    #[ts(type = "number | null")]
    pub time_boot_ms: Option<u32>,
    /// Mission planned for / loaded on this aircraft.
    pub mission: Option<MissionStatus>,
    /// The guided procedure in progress for this aircraft.
    pub run: Option<RunState>,
    /// PX4 version reported by the autopilot ("1.14.3"), if known.
    pub autopilot_version: Option<String>,
    /// What PX4 will do if a failsafe triggers now (UI-02).
    pub what_next: Vec<WhatNext>,
    /// Battery use measured over the last minutes in the air, %/min.
    pub battery_rate_pct_min: Option<f32>,
    /// Camera trigger count since the last arm (CAMERA_TRIGGER).
    pub camera_triggers: Option<u32>,
    /// Time on station (MD-03): seconds left before the aircraft must start home to land with
    /// the battery at PX4's low-battery warning level, from the measured battery use and the
    /// return time. Null when any of those is unknown or the aircraft is on the ground.
    pub time_on_station_s: Option<f32>,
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
    /// A pending request or offer for this authority.
    pub transfer: Option<AuthorityTransfer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TransferKind {
    /// Another station asked the holder.
    Request,
    /// The holder offered it to a named station.
    Offer,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct AuthorityTransfer {
    pub kind: TransferKind,
    pub from_station: String,
    pub from_user: String,
    pub to_station: Option<String>,
    #[ts(type = "number")]
    pub expires_in_ms: u64,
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
    /// `title` and `action` as translatable text (NF-07).
    #[serde(default)]
    pub title_tr: Text,
    #[serde(default)]
    pub action_tr: Text,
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
    #[serde(default)]
    pub text_tr: Text,
}

// ---------------------------------------------------------------------------------------------
// Missions (MD-01)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MissionType {
    Survey,
    Patrol,
    Corridor,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ParamSpec {
    pub key: String,
    pub label: String,
    pub unit: String,
    pub default: f64,
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TemplateInfo {
    pub id: String,
    pub name: String,
    pub mission_type: MissionType,
    pub version: u32,
    pub description: String,
    /// What the operator draws on the map: "area" (polygon), "points" or "line".
    pub draw: String,
    pub min_points: u32,
    pub params: Vec<ParamSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MissionRequest {
    pub template: String,
    /// Points drawn on the map, [lat, lon].
    pub points: Vec<[f64; 2]>,
    #[ts(type = "Record<string, number>")]
    pub params: std::collections::BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ItemKind {
    Takeoff,
    Waypoint,
    /// Ground speed for the following legs (param = m/s).
    ChangeSpeed,
    CameraTriggerDistance,
    ReturnToLaunch,
    Land,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MissionItem {
    pub kind: ItemKind,
    pub lat: f64,
    pub lon: f64,
    pub alt_rel_m: f32,
    /// Kind-specific value (camera trigger distance in metres).
    pub param: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MissionPlan {
    pub id: String,
    pub aircraft: u8,
    pub template: String,
    pub template_name: String,
    pub template_version: u32,
    pub mission_type: MissionType,
    pub points: Vec<[f64; 2]>,
    #[ts(type = "Record<string, number>")]
    pub params: std::collections::BTreeMap<String, f64>,
    pub items: Vec<MissionItem>,
    pub length_m: f32,
    pub duration_s: f32,
    #[ts(type = "number")]
    pub created_utc_ms: u64,
    pub created_by: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CheckStatus {
    Pass,
    Fail,
    /// Could not be evaluated (missing data or model). Never counts as a pass.
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ValidationCheck {
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
    /// `name` and `detail` as translatable text (NF-07).
    #[serde(default)]
    pub name_tr: Text,
    #[serde(default)]
    pub detail_tr: Text,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ValidationReport {
    /// No check failed. Unknown checks do not block upload but stay visible.
    pub ok: bool,
    pub checks: Vec<ValidationCheck>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MissionStatus {
    pub plan_id: String,
    pub name: String,
    pub items: Vec<MissionItem>,
    pub validation_ok: bool,
    pub uploaded: bool,
    /// Read back from the aircraft and identical to the plan.
    pub verified: bool,
    #[ts(type = "number | null")]
    pub uploaded_utc_ms: Option<u64>,
    pub current_seq: Option<u16>,
    pub detail: Option<String>,
    /// Progress while flying it (MD-02).
    pub progress: Option<MissionProgress>,
    /// Line spacing for survey coverage shading, metres.
    pub swath_m: Option<f32>,
}

// ---------------------------------------------------------------------------------------------
// Procedures (PR-01..03) and mission records (DP-01)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum StepKind {
    Auto,
    Manual,
    Value,
    Signoff,
    Action,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum StepStatus {
    Pending,
    Passed,
    Failed,
    Overridden,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StepState {
    pub id: String,
    pub phase: String,
    pub kind: StepKind,
    pub text: String,
    pub role: Role,
    pub status: StepStatus,
    /// Live evaluation of an automatic check while it is pending.
    pub live: Option<CheckStatus>,
    pub detail: Option<String>,
    pub value: Option<f64>,
    pub unit: Option<String>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub by: Option<String>,
    #[ts(type = "number | null")]
    pub at_utc_ms: Option<u64>,
    pub override_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PhaseState {
    pub id: String,
    pub name: String,
    pub steps: Vec<StepState>,
    pub complete: bool,
    /// An earlier phase is not complete yet.
    pub locked: bool,
    /// Commands this phase gates (e.g. arm, takeoff).
    pub gates: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MissionOutcome {
    Completed,
    Partial,
    Aborted,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RunState {
    pub record_id: String,
    pub procedure_id: String,
    pub procedure_name: String,
    pub procedure_version: u32,
    pub mission_id: Option<String>,
    pub override_role: Role,
    pub phases: Vec<PhaseState>,
    pub closed: bool,
    pub outcome: Option<MissionOutcome>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProcedureInfo {
    pub id: String,
    pub name: String,
    pub version: u32,
    pub applies_to: Vec<MissionType>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RecordListItem {
    pub id: String,
    pub aircraft: u8,
    pub aircraft_name: String,
    pub mission_name: Option<String>,
    #[ts(type = "number")]
    pub started_utc_ms: u64,
    #[ts(type = "number | null")]
    pub closed_utc_ms: Option<u64>,
    pub outcome: Option<MissionOutcome>,
    pub overrides: u32,
    pub verdict: Option<String>,
    pub sync: Option<SyncState>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RecordEvent {
    #[ts(type = "number")]
    pub t_utc_ms: u64,
    pub kind: String,
    pub text: String,
}

/// The mission record (DP-01), assembled for the post-flight summary.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RecordSummary {
    pub id: String,
    pub aircraft: u8,
    pub aircraft_name: String,
    pub core_version: String,
    pub station: String,
    pub mission: Option<MissionPlan>,
    pub procedure_id: String,
    pub procedure_name: String,
    pub procedure_version: u32,
    /// Everyone who acted, as "user (roles) at station".
    pub crew: Vec<String>,
    #[ts(type = "number")]
    pub started_utc_ms: u64,
    #[ts(type = "number | null")]
    pub takeoff_utc_ms: Option<u64>,
    #[ts(type = "number | null")]
    pub landing_utc_ms: Option<u64>,
    #[ts(type = "number | null")]
    pub closed_utc_ms: Option<u64>,
    pub flight_duration_s: Option<f32>,
    pub outcome: Option<MissionOutcome>,
    pub outcome_reason: Option<String>,
    pub closed_by: Option<String>,
    pub steps: Vec<StepState>,
    pub overrides: Vec<StepState>,
    pub commands: Vec<RecordEvent>,
    pub alerts: Vec<RecordEvent>,
    /// Session telemetry log for FlightLens.
    pub tlog: Option<String>,
    /// This flight's log and its FlightLens analysis (DP-02).
    pub log: Option<LogSync>,
    /// Battery IDs used on this flight.
    pub batteries: Vec<String>,
}


// ---------------------------------------------------------------------------------------------
// What happens next (UI-02)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum FailsafeEvent {
    LinkLoss,
    LowBattery,
    Geofence,
    RcLoss,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct WhatNext {
    pub event: FailsafeEvent,
    /// "Link lost now: hold 10 s, then return home at 60 m, about 4 min".
    pub text: String,
    #[serde(default)]
    pub text_tr: Text,
    /// The parameters used, e.g. "NAV_DLL_ACT=2, COM_DL_LOSS_T=10 s".
    pub source: String,
    /// Unknown: a parameter or the PX4 version is not in the mapping. Never a guess.
    pub known: bool,
    /// The configured outcome deserves attention (failsafe disabled, fence close, ...).
    pub caution: bool,
}

// ---------------------------------------------------------------------------------------------
// Survey progress (MD-02)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct MissionProgress {
    /// Distance flown along the planned route, 0-100.
    pub percent: f32,
    pub remaining_m: f32,
    /// Survey lines completed / total (surveys only).
    pub lines_done: Option<u32>,
    pub lines_total: Option<u32>,
    /// Index of each completed line, for the coverage shading.
    pub lines_covered: Vec<u32>,
    pub photos: Option<u32>,
    pub photos_planned: Option<u32>,
    /// Time to the end of the mission including the return, at the planned speed.
    pub eta_s: Option<f32>,
    /// Battery expected on landing, from the measured consumption. `None` = not enough data.
    pub battery_at_finish_pct: Option<f32>,
}

// ---------------------------------------------------------------------------------------------
// Data platform: FlightLens sync (DP-02), maintenance and fleet (DP-03, DP-04)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum SyncState {
    /// Waiting for FlightLens (not reachable, or not configured).
    Queued,
    /// Uploaded; FlightLens is analysing it.
    Analysing,
    /// Verdict received and written into the record.
    Done,
    /// FlightLens could not read or analyse the log.
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct LogSync {
    pub state: SyncState,
    pub path: String,
    pub sha256: String,
    #[ts(type = "number")]
    pub size_bytes: u64,
    pub attempts: u32,
    pub last_error: Option<String>,
    pub flightlens_id: Option<String>,
    /// healthy | attention | problem | insufficient_data (FlightLens' words).
    pub verdict: Option<String>,
    #[ts(type = "number | null")]
    pub score: Option<i64>,
    #[ts(type = "number | null")]
    pub problems: Option<i64>,
    #[ts(type = "number | null")]
    pub attentions: Option<i64>,
    pub report_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum FleetState {
    Ready,
    CheckRequired,
    InMaintenance,
    Flying,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct MaintenanceItem {
    pub id: String,
    pub text: String,
    /// Hours (or cycles) used since the item was last done.
    pub used: f32,
    pub limit: f32,
    pub unit: String,
    pub due: bool,
    #[ts(type = "number | null")]
    pub last_done_utc_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct FleetAircraft {
    pub name: String,
    pub system_id: Option<u8>,
    pub state: FleetState,
    /// Why the state is what it is ("Airframe inspection overdue", "FlightLens: problem").
    pub reasons: Vec<String>,
    /// `reasons` as translatable text (NF-07).
    #[serde(default)]
    pub reasons_tr: Vec<Text>,
    pub flights: u32,
    pub hours: f32,
    #[ts(type = "number | null")]
    pub last_flight_utc_ms: Option<u64>,
    pub last_verdict: Option<String>,
    pub last_report_url: Option<String>,
    pub items: Vec<MaintenanceItem>,
    pub maintenance_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, PartialEq)]
#[ts(export)]
pub struct BatteryInfo {
    pub id: String,
    pub cycles: u32,
    pub max_cycles: u32,
    pub due: bool,
    #[ts(type = "number | null")]
    pub last_used_utc_ms: Option<u64>,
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
            reply: Reply::result(CommandOutcome::NoAuthority, "x"),
        })
        .unwrap();
        assert!(s.contains(r#""type":"reply""#) && s.contains(r#""status":"command_result""#));
        assert!(s.contains(r#""outcome":"no_authority""#));
    }
}
