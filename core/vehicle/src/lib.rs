//! Vehicle state: one source of truth per aircraft (keyed by MAVLink system id).
//!
//! Every value group carries the time it was last received, so snapshots report its age and
//! mark it stale instead of presenting the last good value as current.

use serde::Deserialize;
use skywin_links::Inbound;
use skywin_proto::api::{
    AircraftState, FlightMode, Freshness, GimbalState, GimbalYawFrame, Home, LandedState, SensorHealth,
};
use skywin_proto::mavlink::dialects::common::*;
use skywin_proto::{px4, MavMessage};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::{Duration, Instant};

/// When each value group counts as stale.
#[derive(Debug, Clone, Deserialize)]
pub struct StaleAfter {
    pub heartbeat_ms: u64,
    pub position_ms: u64,
    pub attitude_ms: u64,
    pub hud_ms: u64,
    pub battery_ms: u64,
    pub gps_ms: u64,
    pub health_ms: u64,
}

impl Default for StaleAfter {
    fn default() -> Self {
        Self {
            heartbeat_ms: 3000,
            position_ms: 2000,
            attitude_ms: 1000,
            hud_ms: 2000,
            battery_ms: 5000,
            gps_ms: 3000,
            health_ms: 5000,
        }
    }
}

/// Something that changed, for alerts, the recorder and command acknowledgement.
#[derive(Debug, Clone, PartialEq)]
pub enum VehicleEvent {
    Discovered { system_id: u8 },
    ModeChanged { system_id: u8, from: Option<FlightMode>, to: FlightMode },
    ArmedChanged { system_id: u8, armed: bool },
    LandedChanged { system_id: u8, state: LandedState },
    StatusText { system_id: u8, severity: u8, text: String },
    CommandAck { system_id: u8, command: MavCmd, result: MavResult },
}

#[derive(Debug, Default, Clone)]
pub struct Vehicle {
    pub system_id: u8,
    pub autopilot: Option<MavAutopilot>,
    pub vehicle_type: Option<MavType>,
    hb_at: Option<Instant>,
    /// Any message from the autopilot (aliveness survives heavy loss better than 1 Hz heartbeats).
    rx_at: Option<Instant>,
    pub mode: Option<FlightMode>,
    pub armed: Option<bool>,
    pub system_status: Option<MavState>,
    pub landed: Option<LandedState>,
    landed_at: Option<Instant>,

    pos_at: Option<Instant>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub alt_amsl_m: Option<f32>,
    pub alt_rel_m: Option<f32>,
    pub heading_deg: Option<f32>,
    pub vel_ned: Option<[f32; 3]>,
    pub time_boot_ms: Option<u32>,

    att_at: Option<Instant>,
    pub rpy_deg: Option<[f32; 3]>,

    hud_at: Option<Instant>,
    pub airspeed: Option<f32>,
    pub groundspeed: Option<f32>,
    pub climb: Option<f32>,
    pub throttle: Option<f32>,

    bat_at: Option<Instant>,
    pub battery_v: Option<f32>,
    pub battery_a: Option<f32>,
    pub battery_pct: Option<f32>,
    pub cell_spread_v: Option<f32>,

    gps_at: Option<Instant>,
    pub gps_fix: Option<GpsFixType>,
    pub satellites: Option<u8>,
    pub hdop: Option<f32>,

    health_at: Option<Instant>,
    sensors: Option<(MavSysStatusSensor, MavSysStatusSensor, MavSysStatusSensor)>,

    pub home: Option<Home>,
    track: VecDeque<[f64; 2]>,
    track_at: Option<Instant>,

    /// Parameters read from the autopilot (PARAM_VALUE), decoded to numbers.
    pub params: HashMap<String, f64>,
    /// AUTOPILOT_VERSION.flight_sw_version (major<<24 | minor<<16 | patch<<8 | type).
    pub flight_sw_version: Option<u32>,
    /// Battery samples in the air, for the consumption rate.
    battery_hist: VecDeque<(Instant, f32)>,
    pub camera_triggers: Option<u32>,

    gimbal_at: Option<Instant>,
    /// Gimbal pitch / yaw in degrees, yaw in the frame of `gimbal_frame`.
    pub gimbal: Option<(f32, f32)>,
    /// The frame of the gimbal's yaw, from its flags; `None` when the flags contradict.
    pub gimbal_frame: Option<GimbalYawFrame>,
    pub recording: bool,
    /// Images reported by the camera (CAMERA_IMAGE_CAPTURED).
    pub photos: u32,
}

/// Sensors listed in the health panel, in display order.
const SENSORS: &[(&str, MavSysStatusSensor)] = &[
    ("Gyro", MavSysStatusSensor::MAV_SYS_STATUS_SENSOR_3D_GYRO),
    ("Accel", MavSysStatusSensor::MAV_SYS_STATUS_SENSOR_3D_ACCEL),
    ("Mag", MavSysStatusSensor::MAV_SYS_STATUS_SENSOR_3D_MAG),
    ("Baro", MavSysStatusSensor::MAV_SYS_STATUS_SENSOR_ABSOLUTE_PRESSURE),
    ("GPS", MavSysStatusSensor::MAV_SYS_STATUS_SENSOR_GPS),
    ("AHRS/EKF", MavSysStatusSensor::MAV_SYS_STATUS_AHRS),
    ("RC", MavSysStatusSensor::MAV_SYS_STATUS_SENSOR_RC_RECEIVER),
    ("Battery", MavSysStatusSensor::MAV_SYS_STATUS_SENSOR_BATTERY),
    ("Geofence", MavSysStatusSensor::MAV_SYS_STATUS_GEOFENCE),
    ("Pre-arm", MavSysStatusSensor::MAV_SYS_STATUS_PREARM_CHECK),
];

const TRACK_POINTS: usize = 900;
/// Consumption rate needs at least this much flight, and uses at most the last few minutes.
const RATE_MIN_SPAN: Duration = Duration::from_secs(60);
const RATE_WINDOW: Duration = Duration::from_secs(180);

/// PX4 sends integer parameters "bytewise": the integer's bits travel in the float field.
pub fn decode_param(value: f32, ty: MavParamType) -> f64 {
    let bits = value.to_bits();
    match ty {
        MavParamType::MAV_PARAM_TYPE_REAL32 | MavParamType::MAV_PARAM_TYPE_REAL64 => value as f64,
        MavParamType::MAV_PARAM_TYPE_INT32 => bits as i32 as f64,
        MavParamType::MAV_PARAM_TYPE_UINT32 => bits as f64,
        MavParamType::MAV_PARAM_TYPE_INT16 => bits as u16 as i16 as f64,
        MavParamType::MAV_PARAM_TYPE_UINT16 => bits as u16 as f64,
        MavParamType::MAV_PARAM_TYPE_INT8 => bits as u8 as i8 as f64,
        MavParamType::MAV_PARAM_TYPE_UINT8 => bits as u8 as f64,
        _ => value as f64,
    }
}

/// Pitch and yaw (degrees) from a gimbal attitude quaternion [w, x, y, z].
pub fn gimbal_angles(q: [f32; 4]) -> (f32, f32) {
    let [w, x, y, z] = q;
    let pitch = (2.0 * (w * y - z * x)).clamp(-1.0, 1.0).asin();
    let yaw = (2.0 * (w * z + x * y)).atan2(1.0 - 2.0 * (y * y + z * z));
    (pitch.to_degrees(), yaw.to_degrees())
}

/// The frame of a gimbal's yaw from GIMBAL_DEVICE_FLAGS (message GIMBAL_DEVICE_ATTITUDE_STATUS):
/// YAW_IN_VEHICLE_FRAME (32) or YAW_IN_EARTH_FRAME (64); with neither, for older gimbals,
/// YAW_LOCK (16) means earth frame and its absence vehicle frame. Both set is not allowed by
/// the standard: unknown, never a guess.
pub fn gimbal_yaw_frame(flags: u16) -> Option<GimbalYawFrame> {
    const YAW_LOCK: u16 = 16;
    const IN_VEHICLE: u16 = 32;
    const IN_EARTH: u16 = 64;
    match (flags & IN_VEHICLE != 0, flags & IN_EARTH != 0) {
        (true, true) => None,
        (true, false) => Some(GimbalYawFrame::Vehicle),
        (false, true) => Some(GimbalYawFrame::Earth),
        (false, false) if flags & YAW_LOCK != 0 => Some(GimbalYawFrame::Earth),
        (false, false) => Some(GimbalYawFrame::Vehicle),
    }
}

/// "1.14.3" from AUTOPILOT_VERSION.flight_sw_version.
pub fn version_string(v: u32) -> String {
    format!("{}.{}.{}", v >> 24, (v >> 16) & 0xFF, (v >> 8) & 0xFF)
}

fn age(at: Option<Instant>, now: Instant, stale_ms: u64) -> Freshness {
    match at {
        None => Freshness { age_ms: None, stale: true },
        Some(t) => {
            let a = now.saturating_duration_since(t).as_millis() as u64;
            Freshness { age_ms: Some(a), stale: a > stale_ms }
        }
    }
}

/// Great-circle distance in metres.
pub fn distance_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let r = 6_371_000.0;
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dp = p2 - p1;
    let dl = (lon2 - lon1).to_radians();
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * r * a.sqrt().asin()
}

impl Vehicle {
    pub fn connected(&self, now: Instant, stale: &StaleAfter) -> bool {
        self.rx_at.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(stale.heartbeat_ms))
    }

    /// In the air as far as we know: landed state says so, or (without landed state) armed.
    /// Unknown is treated as airborne, so in-flight safety rules apply when unsure.
    pub fn airborne(&self) -> bool {
        match self.landed {
            Some(LandedState::OnGround) => false,
            Some(LandedState::Undefined) | None => self.armed != Some(false),
            Some(_) => true,
        }
    }

    /// Battery used per minute over the last few minutes in the air; `None` with too little data.
    pub fn battery_rate_pct_min(&self) -> Option<f32> {
        let (t0, p0) = self.battery_hist.front()?;
        let (t1, p1) = self.battery_hist.back()?;
        let span = t1.saturating_duration_since(*t0);
        if span < RATE_MIN_SPAN {
            return None;
        }
        Some(((p0 - p1) / (span.as_secs_f32() / 60.0)).max(0.0))
    }

    pub fn distance_home_m(&self) -> Option<f32> {
        let h = self.home.as_ref()?;
        Some(distance_m(self.lat?, self.lon?, h.lat, h.lon) as f32)
    }

    fn apply(&mut self, msg: &MavMessage, component_id: u8, now: Instant, events: &mut Vec<VehicleEvent>) {
        let sid = self.system_id;
        if component_id == 1 {
            self.rx_at = Some(now);
        }
        match msg {
            MavMessage::HEARTBEAT(hb) => {
                // Only the autopilot's heartbeat describes the vehicle (cameras/gimbals send theirs too).
                if hb.autopilot == MavAutopilot::MAV_AUTOPILOT_INVALID || component_id != 1 {
                    return;
                }
                self.hb_at = Some(now);
                self.autopilot = Some(hb.autopilot);
                self.vehicle_type = Some(hb.mavtype);
                self.system_status = Some(hb.system_status);
                let mode = if hb.autopilot == MavAutopilot::MAV_AUTOPILOT_PX4 {
                    px4::decode(hb.custom_mode)
                } else {
                    FlightMode::Unknown
                };
                if self.mode != Some(mode) {
                    events.push(VehicleEvent::ModeChanged { system_id: sid, from: self.mode, to: mode });
                    self.mode = Some(mode);
                }
                let armed = hb.base_mode.contains(MavModeFlag::MAV_MODE_FLAG_SAFETY_ARMED);
                if armed && self.armed == Some(false) {
                    self.camera_triggers = Some(0);
                    self.battery_hist.clear();
                }
                if self.armed != Some(armed) {
                    if self.armed.is_some() || armed {
                        events.push(VehicleEvent::ArmedChanged { system_id: sid, armed });
                    }
                    self.armed = Some(armed);
                }
            }
            MavMessage::GLOBAL_POSITION_INT(p) => {
                self.pos_at = Some(now);
                let (lat, lon) = (p.lat as f64 / 1e7, p.lon as f64 / 1e7);
                self.lat = Some(lat);
                self.lon = Some(lon);
                self.alt_amsl_m = Some(p.alt as f32 / 1000.0);
                self.alt_rel_m = Some(p.relative_alt as f32 / 1000.0);
                self.heading_deg = (p.hdg != u16::MAX).then(|| p.hdg as f32 / 100.0);
                self.vel_ned = Some([p.vx as f32 / 100.0, p.vy as f32 / 100.0, p.vz as f32 / 100.0]);
                self.time_boot_ms = Some(p.time_boot_ms);
                let moved = self
                    .track
                    .back()
                    .is_none_or(|last| distance_m(last[0], last[1], lat, lon) > 1.5);
                let due = self.track_at.is_none_or(|t| now.saturating_duration_since(t) > Duration::from_millis(500));
                if moved && due {
                    self.track.push_back([lat, lon]);
                    self.track_at = Some(now);
                    while self.track.len() > TRACK_POINTS {
                        self.track.pop_front();
                    }
                }
            }
            MavMessage::ATTITUDE(a) => {
                self.att_at = Some(now);
                self.rpy_deg = Some([a.roll.to_degrees(), a.pitch.to_degrees(), a.yaw.to_degrees()]);
            }
            MavMessage::VFR_HUD(h) => {
                self.hud_at = Some(now);
                self.airspeed = Some(h.airspeed);
                self.groundspeed = Some(h.groundspeed);
                self.climb = Some(h.climb);
                self.throttle = Some(h.throttle as f32);
            }
            MavMessage::SYS_STATUS(s) => {
                self.health_at = Some(now);
                self.sensors = Some((
                    s.onboard_control_sensors_present,
                    s.onboard_control_sensors_enabled,
                    s.onboard_control_sensors_health,
                ));
                self.bat_at = Some(now);
                self.battery_v = (s.voltage_battery != u16::MAX).then(|| s.voltage_battery as f32 / 1000.0);
                self.battery_a = (s.current_battery >= 0).then(|| s.current_battery as f32 / 100.0);
                self.battery_pct = (s.battery_remaining >= 0).then_some(s.battery_remaining as f32);
                if let (Some(p), Some(LandedState::InAir | LandedState::Landing)) = (self.battery_pct, self.landed) {
                    if self.battery_hist.back().is_none_or(|(t, _)| now.saturating_duration_since(*t) >= Duration::from_secs(5)) {
                        self.battery_hist.push_back((now, p));
                    }
                    while self.battery_hist.front().is_some_and(|(t, _)| now.saturating_duration_since(*t) > RATE_WINDOW) {
                        self.battery_hist.pop_front();
                    }
                }
            }
            MavMessage::BATTERY_STATUS(b) if b.id == 0 => {
                let cells: Vec<f32> = b
                    .voltages
                    .iter()
                    .filter(|v| **v != u16::MAX && **v != 0)
                    .map(|v| *v as f32 / 1000.0)
                    .collect();
                if cells.len() > 1 {
                    let max = cells.iter().cloned().fold(f32::MIN, f32::max);
                    let min = cells.iter().cloned().fold(f32::MAX, f32::min);
                    self.cell_spread_v = Some(max - min);
                }
                if b.battery_remaining >= 0 {
                    self.battery_pct = Some(b.battery_remaining as f32);
                }
                self.bat_at = Some(now);
            }
            MavMessage::GPS_RAW_INT(g) => {
                self.gps_at = Some(now);
                self.gps_fix = Some(g.fix_type);
                self.satellites = (g.satellites_visible != u8::MAX).then_some(g.satellites_visible);
                self.hdop = (g.eph != u16::MAX).then(|| g.eph as f32 / 100.0);
            }
            MavMessage::EXTENDED_SYS_STATE(e) => {
                let state = match e.landed_state {
                    MavLandedState::MAV_LANDED_STATE_ON_GROUND => LandedState::OnGround,
                    MavLandedState::MAV_LANDED_STATE_IN_AIR => LandedState::InAir,
                    MavLandedState::MAV_LANDED_STATE_TAKEOFF => LandedState::Takeoff,
                    MavLandedState::MAV_LANDED_STATE_LANDING => LandedState::Landing,
                    _ => LandedState::Undefined,
                };
                self.landed_at = Some(now);
                if self.landed != Some(state) {
                    events.push(VehicleEvent::LandedChanged { system_id: sid, state });
                    self.landed = Some(state);
                }
            }
            MavMessage::HOME_POSITION(h) => {
                self.home = Some(Home {
                    lat: h.latitude as f64 / 1e7,
                    lon: h.longitude as f64 / 1e7,
                    alt_amsl_m: h.altitude as f32 / 1000.0,
                });
            }
            MavMessage::STATUSTEXT(t) => {
                let text = t.text.to_str().unwrap_or("").trim_end_matches('\0').trim().to_string();
                if !text.is_empty() {
                    events.push(VehicleEvent::StatusText { system_id: sid, severity: t.severity as u8, text });
                }
            }
            MavMessage::PARAM_VALUE(pv) => {
                let id = pv.param_id.to_str().unwrap_or("").trim_end_matches('\0').to_string();
                if !id.is_empty() {
                    self.params.insert(id, decode_param(pv.param_value, pv.param_type));
                }
            }
            MavMessage::AUTOPILOT_VERSION(av) if component_id == 1 => {
                self.flight_sw_version = Some(av.flight_sw_version);
            }
            MavMessage::GIMBAL_DEVICE_ATTITUDE_STATUS(g) => {
                self.gimbal_at = Some(now);
                self.gimbal = Some(gimbal_angles(g.q));
                self.gimbal_frame = gimbal_yaw_frame(g.flags.bits());
            }
            MavMessage::CAMERA_CAPTURE_STATUS(c) => {
                self.recording = c.video_status == 1;
            }
            MavMessage::CAMERA_IMAGE_CAPTURED(_) => {
                self.photos += 1;
            }
            MavMessage::CAMERA_TRIGGER(_) => {
                self.camera_triggers = Some(self.camera_triggers.unwrap_or(0) + 1);
            }
            MavMessage::COMMAND_ACK(a) => {
                events.push(VehicleEvent::CommandAck { system_id: sid, command: a.command, result: a.result });
            }
            _ => {}
        }
    }

    pub fn state(&self, now: Instant, stale: &StaleAfter, name: &str) -> AircraftState {
        let sensors = match self.sensors {
            Some((present, enabled, health)) => SENSORS
                .iter()
                .filter(|(_, f)| present.contains(*f))
                .map(|(n, f)| SensorHealth {
                    name: (*n).into(),
                    present: true,
                    enabled: enabled.contains(*f),
                    healthy: health.contains(*f),
                })
                .collect(),
            None => vec![],
        };
        let gps_fix_ok = self.gps_fix.map(|f| {
            matches!(
                f,
                GpsFixType::GPS_FIX_TYPE_3D_FIX
                    | GpsFixType::GPS_FIX_TYPE_DGPS
                    | GpsFixType::GPS_FIX_TYPE_RTK_FLOAT
                    | GpsFixType::GPS_FIX_TYPE_RTK_FIXED
            )
        });
        let landed_fresh = self.landed_at.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(5));
        AircraftState {
            system_id: self.system_id,
            name: name.to_string(),
            connected: self.connected(now, stale),
            autopilot: self.autopilot.map(|a| enum_name(&a, "MAV_AUTOPILOT_")).unwrap_or_default(),
            vehicle_type: self.vehicle_type.map(|a| enum_name(&a, "MAV_TYPE_")).unwrap_or_default(),
            heartbeat: age(self.hb_at, now, stale.heartbeat_ms),
            mode: self.mode,
            armed: self.armed,
            system_status: self.system_status.map(|s| enum_name(&s, "MAV_STATE_")),
            landed: if landed_fresh { self.landed } else { None },
            position: age(self.pos_at, now, stale.position_ms),
            lat: self.lat,
            lon: self.lon,
            alt_amsl_m: self.alt_amsl_m,
            alt_rel_m: self.alt_rel_m,
            heading_deg: self.heading_deg,
            vn_ms: self.vel_ned.map(|v| v[0]),
            ve_ms: self.vel_ned.map(|v| v[1]),
            vd_ms: self.vel_ned.map(|v| v[2]),
            attitude: age(self.att_at, now, stale.attitude_ms),
            roll_deg: self.rpy_deg.map(|v| v[0]),
            pitch_deg: self.rpy_deg.map(|v| v[1]),
            yaw_deg: self.rpy_deg.map(|v| v[2]),
            hud: age(self.hud_at, now, stale.hud_ms),
            airspeed_ms: self.airspeed,
            groundspeed_ms: self.groundspeed,
            climb_ms: self.climb,
            throttle_pct: self.throttle,
            battery: age(self.bat_at, now, stale.battery_ms),
            battery_v: self.battery_v,
            battery_a: self.battery_a,
            battery_pct: self.battery_pct,
            cell_spread_v: self.cell_spread_v,
            gps: age(self.gps_at, now, stale.gps_ms),
            gps_fix: self.gps_fix.map(|f| enum_name(&f, "GPS_FIX_TYPE_")),
            gps_fix_ok,
            satellites: self.satellites,
            hdop: self.hdop,
            health: age(self.health_at, now, stale.health_ms),
            sensors,
            home: self.home.clone(),
            distance_home_m: self.distance_home_m(),
            active_link: None,
            authority: None,
            track: self.track.iter().copied().collect(),
            time_boot_ms: self.time_boot_ms,
            mission: None,
            run: None,
            autopilot_version: self.flight_sw_version.map(version_string),
            what_next: vec![],
            battery_rate_pct_min: self.battery_rate_pct_min(),
            camera_triggers: self.camera_triggers,
            time_on_station_s: None,
            payload_authority: None,
            gimbal: self.gimbal_at.map(|_| GimbalState {
                pitch_deg: self.gimbal.map(|g| g.0),
                yaw_deg: self.gimbal.map(|g| g.1),
                yaw_frame: self.gimbal_frame,
                recording: self.recording,
                photos: self.photos,
                freshness: age(self.gimbal_at, now, stale.attitude_ms * 2),
            }),
            // Filled by the core from its video ingest.
            signing: None,
            video: None,
        }
    }
}

fn enum_name(v: &impl std::fmt::Debug, prefix: &str) -> String {
    let s = format!("{v:?}");
    s.strip_prefix(prefix).unwrap_or(&s).to_string()
}

#[derive(Debug, Default)]
pub struct VehicleStore {
    vehicles: BTreeMap<u8, Vehicle>,
    names: HashMap<u8, String>,
    pub stale: StaleAfter,
}

impl VehicleStore {
    pub fn new(stale: StaleAfter, names: HashMap<u8, String>) -> Self {
        Self { vehicles: BTreeMap::new(), names, stale }
    }

    pub fn name(&self, system_id: u8) -> String {
        self.names.get(&system_id).cloned().unwrap_or_else(|| format!("Aircraft {system_id}"))
    }

    pub fn apply(&mut self, inbound: &Inbound) -> Vec<VehicleEvent> {
        let f = &inbound.frame;
        let Some(msg) = &f.msg else { return vec![] };
        if f.system_id == skywin_proto::codec::GCS_SYSTEM_ID || f.system_id == 0 {
            return vec![];
        }
        let mut events = vec![];
        // A system becomes a vehicle on its first autopilot heartbeat.
        if let std::collections::btree_map::Entry::Vacant(e) = self.vehicles.entry(f.system_id) {
            match msg {
                MavMessage::HEARTBEAT(hb)
                    if hb.autopilot != MavAutopilot::MAV_AUTOPILOT_INVALID && f.component_id == 1 =>
                {
                    e.insert(Vehicle { system_id: f.system_id, ..Default::default() });
                    events.push(VehicleEvent::Discovered { system_id: f.system_id });
                }
                _ => return events,
            }
        }
        let v = self.vehicles.get_mut(&f.system_id).expect("inserted above");
        v.apply(msg, f.component_id, inbound.at, &mut events);
        events
    }

    pub fn get(&self, system_id: u8) -> Option<&Vehicle> {
        self.vehicles.get(&system_id)
    }

    pub fn snapshot(&self, now: Instant) -> Vec<AircraftState> {
        self.vehicles.values().map(|v| v.state(now, &self.stale, &self.name(v.system_id))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skywin_proto::codec::{decode_datagram, encode};

    fn inbound(sys: u8, comp: u8, msg: MavMessage, at: Instant) -> Inbound {
        let f = decode_datagram(&encode(sys, comp, 0, &msg)).remove(0);
        Inbound { link: "radio".into(), frame: f, at, promoted: None }
    }

    fn hb(custom_mode: u32, armed: bool) -> MavMessage {
        let mut base = MavModeFlag::MAV_MODE_FLAG_CUSTOM_MODE_ENABLED;
        if armed {
            base |= MavModeFlag::MAV_MODE_FLAG_SAFETY_ARMED;
        }
        MavMessage::HEARTBEAT(HEARTBEAT_DATA {
            custom_mode,
            mavtype: MavType::MAV_TYPE_QUADROTOR,
            autopilot: MavAutopilot::MAV_AUTOPILOT_PX4,
            base_mode: base,
            system_status: MavState::MAV_STATE_STANDBY,
            mavlink_version: 3,
        })
    }

    #[test]
    fn heartbeat_creates_vehicle_and_reports_mode_and_arming() {
        let t = Instant::now();
        let mut s = VehicleStore::default();
        let ev = s.apply(&inbound(1, 1, hb(px4::pack(4, 3), false), t));
        assert!(ev.contains(&VehicleEvent::Discovered { system_id: 1 }));
        assert!(ev.contains(&VehicleEvent::ModeChanged { system_id: 1, from: None, to: FlightMode::Hold }));
        let ev = s.apply(&inbound(1, 1, hb(px4::pack(4, 3), true), t));
        assert_eq!(ev, vec![VehicleEvent::ArmedChanged { system_id: 1, armed: true }]);
        let snap = s.snapshot(t);
        assert_eq!(snap[0].mode, Some(FlightMode::Hold));
        assert!(snap[0].connected);
    }

    #[test]
    fn messages_before_a_heartbeat_and_from_gimbals_do_not_make_vehicles() {
        let t = Instant::now();
        let mut s = VehicleStore::default();
        s.apply(&inbound(2, 1, MavMessage::ATTITUDE(ATTITUDE_DATA::default()), t));
        s.apply(&inbound(3, 154, hb(0, false), t));
        assert!(s.snapshot(t).is_empty());
    }

    #[test]
    fn values_go_stale_with_age_and_never_vanish() {
        let t = Instant::now();
        let mut s = VehicleStore::default();
        s.apply(&inbound(1, 1, hb(0, false), t));
        s.apply(&inbound(
            1,
            1,
            MavMessage::GLOBAL_POSITION_INT(GLOBAL_POSITION_INT_DATA {
                lat: 89_806_000,
                lon: 387_578_000,
                alt: 2_355_000,
                relative_alt: 10_000,
                hdg: 9000,
                ..Default::default()
            }),
            t,
        ));
        let fresh = &s.snapshot(t)[0];
        assert!(!fresh.position.stale);
        assert_eq!(fresh.heading_deg, Some(90.0));
        let later = &s.snapshot(t + Duration::from_secs(4))[0];
        assert!(later.position.stale && !later.connected);
        assert_eq!(later.position.age_ms, Some(4000));
        assert_eq!(later.lat, fresh.lat, "value kept but marked stale");
        assert!(later.attitude.stale && later.attitude.age_ms.is_none(), "never received");
    }

    #[test]
    fn unknown_sentinels_are_none() {
        let t = Instant::now();
        let mut s = VehicleStore::default();
        s.apply(&inbound(1, 1, hb(0, false), t));
        s.apply(&inbound(
            1,
            1,
            MavMessage::SYS_STATUS(SYS_STATUS_DATA {
                voltage_battery: u16::MAX,
                current_battery: -1,
                battery_remaining: -1,
                ..Default::default()
            }),
            t,
        ));
        let a = &s.snapshot(t)[0];
        assert_eq!((a.battery_v, a.battery_a, a.battery_pct), (None, None, None));
    }

    #[test]
    fn airborne_is_assumed_when_unknown() {
        let mut v = Vehicle::default();
        assert!(v.airborne(), "nothing known: treat as airborne");
        v.armed = Some(false);
        assert!(!v.airborne());
        v.landed = Some(LandedState::InAir);
        assert!(v.airborne());
    }

    #[test]
    fn gimbal_quaternion_to_angles() {
        // Pitch -30 deg (nose down) then yaw 45 deg.
        let (hp, hy) = ((-30f32).to_radians() / 2.0, 45f32.to_radians() / 2.0);
        // q = q_yaw * q_pitch
        let q = [hy.cos() * hp.cos(), -hy.sin() * hp.sin(), hy.cos() * hp.sin(), hy.sin() * hp.cos()];
        let (p, y) = gimbal_angles(q);
        assert!((p + 30.0).abs() < 0.1 && (y - 45.0).abs() < 0.1, "{p} {y}");
    }

    #[test]
    fn gimbal_yaw_frame_from_flags() {
        assert_eq!(gimbal_yaw_frame(0), Some(GimbalYawFrame::Vehicle), "no flags: legacy vehicle frame");
        assert_eq!(gimbal_yaw_frame(16), Some(GimbalYawFrame::Earth), "legacy yaw lock: earth frame");
        assert_eq!(gimbal_yaw_frame(32), Some(GimbalYawFrame::Vehicle));
        assert_eq!(gimbal_yaw_frame(32 | 16), Some(GimbalYawFrame::Vehicle), "explicit frame wins over yaw lock");
        assert_eq!(gimbal_yaw_frame(64), Some(GimbalYawFrame::Earth));
        assert_eq!(gimbal_yaw_frame(64 | 4), Some(GimbalYawFrame::Earth));
        assert_eq!(gimbal_yaw_frame(32 | 64), None, "contradicting flags: unknown");
    }

    #[test]
    fn px4_integer_params_are_bytewise() {
        // PX4 sends NAV_DLL_ACT=2 as the bits of the integer 2 in the float field.
        let v = f32::from_bits(2);
        assert_eq!(decode_param(v, MavParamType::MAV_PARAM_TYPE_INT32), 2.0);
        assert_eq!(decode_param(f32::from_bits((-1i32) as u32), MavParamType::MAV_PARAM_TYPE_INT32), -1.0);
        assert_eq!(decode_param(0.15, MavParamType::MAV_PARAM_TYPE_REAL32), 0.15f32 as f64);
        assert_eq!(version_string((1 << 24) | (14 << 16) | (3 << 8) | 255), "1.14.3");
    }

    #[test]
    fn battery_rate_needs_a_minute_of_flight() {
        let t = Instant::now();
        let mut v = Vehicle { landed: Some(LandedState::InAir), ..Default::default() };
        let status = |pct: i8| MavMessage::SYS_STATUS(SYS_STATUS_DATA { battery_remaining: pct, ..Default::default() });
        let mut ev = vec![];
        v.apply(&status(90), 1, t, &mut ev);
        v.apply(&status(89), 1, t + Duration::from_secs(30), &mut ev);
        assert_eq!(v.battery_rate_pct_min(), None);
        v.apply(&status(87), 1, t + Duration::from_secs(90), &mut ev);
        let r = v.battery_rate_pct_min().unwrap();
        assert!((r - 2.0).abs() < 0.01, "{r}");
    }

    #[test]
    fn distance_is_reasonable() {
        // ~1.11 km per 0.01 deg latitude.
        let d = distance_m(9.0, 38.0, 9.01, 38.0);
        assert!((d - 1112.0).abs() < 5.0, "{d}");
    }
}
