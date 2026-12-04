//! A small simulated PX4 multicopter for tests and demos when PX4 SITL is not available.
//!
//! It is *not* a flight dynamics model. It reproduces what the GCS sees: PX4 heartbeats and
//! custom modes, the telemetry set and rates, COMMAND_ACK behaviour (including refusals),
//! STATUSTEXT, TIMESYNC answers, low-battery and GCS-link-loss failsafes, and faults you
//! can inject. Real-autopilot verification still happens against PX4 SITL (see docs/adr).

use skywin_proto::codec::{decode_datagram, Encoder};
use skywin_proto::mavlink::dialects::common::*;
use skywin_proto::{api::FlightMode, px4, MavMessage};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

pub mod signing;
pub mod video;

#[derive(Debug, Clone)]
pub struct SimConfig {
    pub system_id: u8,
    /// One UDP "radio" per target; each sends to its GCS address and listens for replies.
    pub links: Vec<String>,
    pub home_lat: f64,
    pub home_lon: f64,
    pub home_alt_amsl: f32,
    /// Speed-up factor for battery drain (1.0 = realistic).
    pub battery_drain: f32,
    /// A simulated payload sending video with KLV. Off by default.
    pub video: Option<video::SimVideo>,
}

impl Default for SimConfig {
    fn default() -> Self {
        Self {
            system_id: 1,
            links: vec!["127.0.0.1:14550".into()],
            // A field near Addis Ababa.
            home_lat: 8.9806,
            home_lon: 38.7578,
            home_alt_amsl: 2355.0,
            battery_drain: 1.0,
            video: None,
        }
    }
}

/// Faults that can be injected while running.
#[derive(Debug, Default, Clone)]
pub struct Faults {
    pub gps_lost: bool,
    pub ekf_fail: bool,
    pub battery_pct: Option<f32>,
    /// Per link: true = this radio sends and receives nothing.
    pub link_down: Vec<bool>,
    /// Do not answer COMMAND_LONG at all (ACK timeout tests).
    pub ignore_commands: bool,
    /// Report a wrong altitude for one item on read-back (verification tests).
    pub corrupt_readback: bool,
    /// The simulated payload stops sending KLV (video continues).
    pub klv_off: bool,
}

const CAPACITY_MAH: f32 = 5000.0;
/// Nominal cruise for the current model (the flown speed comes from MPC_XY_CRUISE).
const NOMINAL_CRUISE: f32 = 8.0;

/// The simulator's PX4 parameters: (value, integer?). Its failsafes and speeds follow these,
/// so the core's what-next predictions can be checked against what the "aircraft" then does.
pub fn default_params() -> std::collections::BTreeMap<String, (f32, bool)> {
    [
        ("NAV_DLL_ACT", 2.0, true),
        // MAVLink signing: 0 off, 1 on except over USB, 2 always (see `signing`).
        ("MAV_SIGN_CFG", 0.0, true),
        ("COM_DL_LOSS_T", 10.0, true),
        ("NAV_RCL_ACT", 2.0, true),
        ("COM_RC_LOSS_T", 0.5, false),
        ("COM_LOW_BAT_ACT", 3.0, true),
        ("BAT_LOW_THR", 0.20, false),
        ("BAT_CRIT_THR", 0.12, false),
        ("BAT_EMERGEN_THR", 0.06, false),
        ("RTL_RETURN_ALT", 30.0, false),
        ("RTL_MIN_DIST", 10.0, false),
        ("MPC_XY_CRUISE", 8.0, false),
        ("MPC_Z_VEL_MAX_UP", 2.5, false),
        ("MPC_LAND_SPEED", 1.2, false),
        ("GF_ACTION", 3.0, true),
        ("GF_MAX_HOR_DIST", 1500.0, false),
        ("GF_MAX_VER_DIST", 120.0, false),
    ]
    .into_iter()
    .map(|(k, v, i)| (k.to_string(), (v, i)))
    .collect()
}

/// PX4 sends integer parameters bytewise in the float field.
pub fn param_value(name: &str, v: f32, is_int: bool, index: u16, count: u16) -> MavMessage {
    MavMessage::PARAM_VALUE(PARAM_VALUE_DATA {
        param_value: if is_int { f32::from_bits(v as i32 as u32) } else { v },
        param_count: count,
        param_index: index,
        param_id: name.into(),
        param_type: if is_int { MavParamType::MAV_PARAM_TYPE_INT32 } else { MavParamType::MAV_PARAM_TYPE_REAL32 },
    })
}

/// The simulator reports PX4 v1.14.3 (release).
pub const FLIGHT_SW_VERSION: u32 = (1 << 24) | (14 << 16) | (3 << 8) | 255;

#[derive(Debug, Clone)]
pub struct VehicleSim {
    pub armed: bool,
    pub mode: FlightMode,
    /// North/East/Up of home, metres.
    pub n: f32,
    pub e: f32,
    pub up: f32,
    pub vn: f32,
    pub ve: f32,
    pub vu: f32,
    pub yaw: f32,
    pub roll: f32,
    pub pitch: f32,
    pub used_mah: f32,
    pub takeoff_alt: f32,
    pub mission_wp: usize,
    pub on_ground: bool,
    pub falling: bool,
    pub landed_for: f32,
    pub flown: bool,
    pub low_batt_warned: bool,
    pub crit_batt_acted: bool,
    pub gcs_lost: bool,
    pub boot: Instant,
    pub statustext: Vec<(MavSeverity, String)>,
    /// Mission stored on the vehicle.
    pub mission: Vec<MISSION_ITEM_INT_DATA>,
    upload: Option<Vec<Option<MISSION_ITEM_INT_DATA>>>,
    pub mission_speed: f32,
    home_lat: f64,
    home_lon: f64,
    pub params: std::collections::BTreeMap<String, (f32, bool)>,
    send_version: bool,
    trigger_dist: f32,
    trigger_acc: f32,
    pending_triggers: u32,
    trigger_seq: u32,
    pub geofence_breached: bool,
    /// Gimbal (degrees): current and commanded pitch/yaw.
    pub gimbal: (f32, f32),
    pub gimbal_target: (f32, f32),
    pub recording: bool,
    pending_images: u32,
    pub images: u32,
}

impl VehicleSim {
    fn new() -> Self {
        Self {
            armed: false,
            mode: FlightMode::Hold,
            n: 0.0,
            e: 0.0,
            up: 0.0,
            vn: 0.0,
            ve: 0.0,
            vu: 0.0,
            yaw: 0.0,
            roll: 0.0,
            pitch: 0.0,
            used_mah: 0.0,
            takeoff_alt: 0.0,
            mission_wp: 0,
            on_ground: true,
            falling: false,
            landed_for: 0.0,
            flown: false,
            low_batt_warned: false,
            crit_batt_acted: false,
            gcs_lost: false,
            boot: Instant::now(),
            statustext: vec![],
            mission: vec![],
            upload: None,
            mission_speed: NOMINAL_CRUISE,
            home_lat: 0.0,
            home_lon: 0.0,
            params: default_params(),
            send_version: false,
            trigger_dist: 0.0,
            trigger_acc: 0.0,
            pending_triggers: 0,
            trigger_seq: 0,
            geofence_breached: false,
            gimbal: (0.0, 0.0),
            gimbal_target: (0.0, 0.0),
            recording: false,
            pending_images: 0,
            images: 0,
        }
    }

    fn say(&mut self, sev: MavSeverity, text: impl Into<String>) {
        self.statustext.push((sev, text.into()));
    }

    pub fn battery_pct(&self, faults: &Faults) -> f32 {
        faults.battery_pct.unwrap_or((100.0 * (1.0 - self.used_mah / CAPACITY_MAH)).clamp(0.0, 100.0))
    }

    pub fn p(&self, name: &str) -> f32 {
        self.params.get(name).map_or(0.0, |v| v.0)
    }

    /// NAV_DLL_ACT / NAV_RCL_ACT: 0 none, 1 hold, 2 return, 3 land (5 terminate, 6 disarm not simulated).
    fn link_loss_mode(action: f32) -> Option<FlightMode> {
        match action.round() as i32 {
            1 => Some(FlightMode::Hold),
            2 => Some(FlightMode::Return),
            3 => Some(FlightMode::Land),
            _ => None,
        }
    }

    /// GF_ACTION: 0 none, 1 warning, 2 hold, 3 return, 5 land (4 terminate not simulated).
    fn geofence_mode(action: f32) -> Option<FlightMode> {
        match action.round() as i32 {
            2 => Some(FlightMode::Hold),
            3 => Some(FlightMode::Return),
            5 => Some(FlightMode::Land),
            _ => None,
        }
    }

    fn current_a(&self) -> f32 {
        if !self.armed {
            0.4
        } else if self.on_ground {
            3.0
        } else {
            16.0 + 2.0 * (self.vn.hypot(self.ve) / NOMINAL_CRUISE) + 3.0 * self.vu.max(0.0)
        }
    }

    /// North/east of home for a mission item position.
    fn ne(&self, it: &MISSION_ITEM_INT_DATA) -> (f32, f32) {
        let lat = it.x as f64 / 1e7;
        let lon = it.y as f64 / 1e7;
        let n = (lat - self.home_lat) * 111_320.0;
        let e = (lon - self.home_lon) * 111_320.0 * self.home_lat.to_radians().cos();
        (n as f32, e as f32)
    }

    fn step(&mut self, dt: f32, faults: &Faults, drain: f32) {
        let slew = 60.0 * dt;
        self.gimbal.0 += (self.gimbal_target.0 - self.gimbal.0).clamp(-slew, slew);
        self.gimbal.1 += (self.gimbal_target.1 - self.gimbal.1).clamp(-slew, slew);
        self.used_mah += self.current_a() * dt * 1000.0 / 3600.0 * drain;

        if self.falling {
            self.vu -= 9.8 * dt;
            self.up += self.vu * dt;
            if self.up <= 0.0 {
                self.up = 0.0;
                self.vu = 0.0;
                self.vn = 0.0;
                self.ve = 0.0;
                self.falling = false;
                self.on_ground = true;
                self.say(MavSeverity::MAV_SEVERITY_EMERGENCY, "Ground impact detected");
            }
            return;
        }
        if !self.armed {
            self.vn = 0.0;
            self.ve = 0.0;
            self.vu = 0.0;
            return;
        }

        let cruise = self.p("MPC_XY_CRUISE").max(1.0);
        let climb = self.p("MPC_Z_VEL_MAX_UP").max(0.5);
        let descent = self.p("MPC_LAND_SPEED").max(0.3);
        let rtl_alt = self.p("RTL_RETURN_ALT");
        let rtl_min = self.p("RTL_MIN_DIST");
        let low = self.p("BAT_LOW_THR") * 100.0;
        let crit = self.p("BAT_CRIT_THR") * 100.0;

        // Failsafes (simplified PX4 behaviour), driven by the same parameters PX4 uses.
        let pct = self.battery_pct(faults);
        if !self.on_ground {
            if pct <= crit && !self.crit_batt_acted {
                self.crit_batt_acted = true;
                // COM_LOW_BAT_ACT: 0 warn only, 2 land, 3 return at critical.
                match self.p("COM_LOW_BAT_ACT").round() as i32 {
                    2 => {
                        self.say(MavSeverity::MAV_SEVERITY_CRITICAL, "Critical battery level! Landing");
                        self.mode = FlightMode::Land;
                    }
                    3 => {
                        self.say(MavSeverity::MAV_SEVERITY_CRITICAL, "Critical battery level! Executing RTL");
                        self.mode = FlightMode::Return;
                    }
                    _ => self.say(MavSeverity::MAV_SEVERITY_CRITICAL, "Critical battery level!"),
                }
            } else if pct <= low && !self.low_batt_warned {
                self.low_batt_warned = true;
                self.say(MavSeverity::MAV_SEVERITY_WARNING, "Low battery level! Return advised");
            }
            // Horizontal geofence around home (GF_MAX_HOR_DIST, GF_ACTION).
            let fence = self.p("GF_MAX_HOR_DIST");
            if fence > 0.0 && !self.geofence_breached && self.n.hypot(self.e) > fence {
                self.geofence_breached = true;
                self.say(MavSeverity::MAV_SEVERITY_CRITICAL, "Geofence breached");
                if let Some(m) = Self::geofence_mode(self.p("GF_ACTION")) {
                    self.mode = m;
                }
            }
        }

        // Target velocity from the mode.
        let (mut tn, mut te, mut tu) = (0.0f32, 0.0f32, 0.0f32);
        let toward = |dn: f32, de: f32, speed: f32| -> (f32, f32) {
            let d = dn.hypot(de);
            if d < 0.5 { (0.0, 0.0) } else { let s = speed.min(d * 0.8); (dn / d * s, de / d * s) }
        };
        match self.mode {
            FlightMode::Takeoff => {
                tu = if self.up < self.takeoff_alt - 0.3 { climb.min((self.takeoff_alt - self.up) * 1.5 + 0.3) } else { 0.0 };
                if self.up >= self.takeoff_alt - 0.3 {
                    self.mode = FlightMode::Hold;
                    self.say(MavSeverity::MAV_SEVERITY_INFO, "Takeoff complete, holding");
                }
            }
            FlightMode::Mission => {
                // Skip non-navigation items, applying the ones that matter here.
                while let Some(it) = self.mission.get(self.mission_wp).cloned() {
                    match it.command {
                        MavCmd::MAV_CMD_DO_CHANGE_SPEED => {
                            if it.param2 > 0.0 {
                                self.mission_speed = it.param2;
                            }
                            self.mission_wp += 1;
                        }
                        MavCmd::MAV_CMD_DO_SET_CAM_TRIGG_DIST => {
                            self.trigger_dist = it.param1.max(0.0);
                            self.trigger_acc = 0.0;
                            if self.trigger_dist > 0.0 && it.param3 > 0.5 {
                                self.pending_triggers += 1; // trigger once immediately
                            }
                            self.mission_wp += 1;
                        }
                        _ => break,
                    }
                }
                match self.mission.get(self.mission_wp).cloned() {
                    None => {
                        self.say(MavSeverity::MAV_SEVERITY_INFO, "Mission finished, loitering");
                        self.mode = FlightMode::Hold;
                        self.mission_wp = 0;
                    }
                    Some(it) if it.command == MavCmd::MAV_CMD_NAV_TAKEOFF => {
                        tu = if self.up < it.z - 0.3 { climb.min((it.z - self.up) * 1.5 + 0.3) } else { 0.0 };
                        if self.up >= it.z - 0.3 {
                            self.mission_wp += 1;
                        }
                    }
                    Some(it) if it.command == MavCmd::MAV_CMD_NAV_WAYPOINT => {
                        let (wn, we) = self.ne(&it);
                        tu = (it.z - self.up).clamp(-descent, climb);
                        let (a, b) = toward(wn - self.n, we - self.e, self.mission_speed);
                        tn = a;
                        te = b;
                        if (wn - self.n).hypot(we - self.e) < 2.0 && (it.z - self.up).abs() < 1.5 {
                            self.say(MavSeverity::MAV_SEVERITY_INFO, format!("Reached waypoint {}", self.mission_wp));
                            self.mission_wp += 1;
                        }
                    }
                    Some(it) if it.command == MavCmd::MAV_CMD_NAV_RETURN_TO_LAUNCH => {
                        self.mode = FlightMode::Return;
                    }
                    Some(it) if it.command == MavCmd::MAV_CMD_NAV_LAND => {
                        self.mode = FlightMode::Land;
                    }
                    Some(_) => self.mission_wp += 1,
                }
            }
            FlightMode::Return => {
                let d = self.n.hypot(self.e);
                // Beyond RTL_MIN_DIST: climb to RTL_RETURN_ALT first. Closer: no climb.
                if d > rtl_min && self.up < rtl_alt - 0.5 {
                    tu = climb;
                } else if d > 1.5 {
                    let (a, b) = toward(-self.n, -self.e, cruise);
                    tn = a;
                    te = b;
                } else {
                    tu = -descent;
                }
            }
            FlightMode::Land => tu = -descent,
            _ => {}
        }

        // First-order response to the target.
        let k = (dt * 2.0).min(1.0);
        let (pn, pe) = (self.vn, self.ve);
        self.vn += (tn - self.vn) * k;
        self.ve += (te - self.ve) * k;
        self.vu += (tu - self.vu) * k;
        self.n += self.vn * dt;
        self.e += self.ve * dt;
        if self.trigger_dist > 0.0 && self.mode == FlightMode::Mission {
            self.trigger_acc += self.vn.hypot(self.ve) * dt;
            while self.trigger_acc >= self.trigger_dist {
                self.trigger_acc -= self.trigger_dist;
                self.pending_triggers += 1;
            }
        }
        self.up += self.vu * dt;

        // Attitude from acceleration (small-angle), yaw along the track.
        let (an, ae) = ((self.vn - pn) / dt, (self.ve - pe) / dt);
        let fwd = an * self.yaw.cos() + ae * self.yaw.sin();
        let side = -an * self.yaw.sin() + ae * self.yaw.cos();
        self.pitch = (-fwd / 9.8).atan().clamp(-0.6, 0.6) + 0.02 * (self.boot.elapsed().as_secs_f32() * 1.7).sin();
        self.roll = (side / 9.8).atan().clamp(-0.6, 0.6) + 0.02 * (self.boot.elapsed().as_secs_f32() * 2.3).cos();
        if self.vn.hypot(self.ve) > 1.0 {
            let want = self.ve.atan2(self.vn);
            let mut d = want - self.yaw;
            while d > std::f32::consts::PI { d -= 2.0 * std::f32::consts::PI; }
            while d < -std::f32::consts::PI { d += 2.0 * std::f32::consts::PI; }
            self.yaw += d * (dt * 1.5).min(1.0);
        }

        if self.up > 0.3 {
            self.on_ground = false;
        }
        if self.up <= 0.0 {
            self.up = 0.0;
            self.vu = self.vu.max(0.0);
            if !self.on_ground {
                self.on_ground = true;
                self.say(MavSeverity::MAV_SEVERITY_INFO, "Landing detected");
                self.mode = FlightMode::Hold;
            }
        }
        // PX4 disarms by itself after landing (COM_DISARM_LAND) or when armed on the ground
        // without taking off (COM_DISARM_PRFLT; longer here so demos are not rushed).
        if self.on_ground && self.armed && self.mode != FlightMode::Takeoff {
            self.landed_for += dt;
            let limit = if self.flown { 2.0 } else { 30.0 };
            if self.landed_for > limit {
                self.armed = false;
                self.flown = false;
                self.say(MavSeverity::MAV_SEVERITY_INFO, "Disarmed by auto disarm on land");
            }
        } else {
            self.landed_for = 0.0;
        }
        if !self.on_ground {
            self.flown = true;
        }
    }

    fn handle_command(&mut self, c: &COMMAND_LONG_DATA, faults: &Faults, home_amsl: f32) -> MavResult {
        use MavResult::*;
        match c.command {
            MavCmd::MAV_CMD_COMPONENT_ARM_DISARM => {
                let arm = c.param1 > 0.5;
                let force = (c.param2 - 21196.0).abs() < 0.5;
                if arm {
                    if self.armed {
                        return MAV_RESULT_ACCEPTED;
                    }
                    if faults.gps_lost {
                        self.say(MavSeverity::MAV_SEVERITY_CRITICAL, "Preflight Fail: GPS fix too low");
                        return MAV_RESULT_DENIED;
                    }
                    if faults.ekf_fail {
                        self.say(MavSeverity::MAV_SEVERITY_CRITICAL, "Preflight Fail: ekf2 not healthy");
                        return MAV_RESULT_DENIED;
                    }
                    if self.battery_pct(faults) < self.p("BAT_LOW_THR") * 100.0 {
                        self.say(MavSeverity::MAV_SEVERITY_CRITICAL, "Arming denied: battery too low");
                        return MAV_RESULT_DENIED;
                    }
                    self.armed = true;
                    self.landed_for = 0.0;
                    self.low_batt_warned = false;
                    self.crit_batt_acted = false;
                    self.say(MavSeverity::MAV_SEVERITY_INFO, "Armed by external command");
                    MAV_RESULT_ACCEPTED
                } else {
                    if !self.on_ground && !force {
                        self.say(MavSeverity::MAV_SEVERITY_CRITICAL, "Disarming denied: not landed");
                        return MAV_RESULT_DENIED;
                    }
                    self.armed = false;
                    if !self.on_ground {
                        self.falling = true;
                    }
                    self.say(MavSeverity::MAV_SEVERITY_INFO, if force { "Disarmed by external command (forced)" } else { "Disarmed by external command" });
                    MAV_RESULT_ACCEPTED
                }
            }
            MavCmd::MAV_CMD_NAV_TAKEOFF => {
                if !self.armed {
                    self.say(MavSeverity::MAV_SEVERITY_CRITICAL, "Takeoff denied: disarmed");
                    return MAV_RESULT_DENIED;
                }
                let alt = if c.param7.is_nan() { 2.5 } else { c.param7 - home_amsl };
                if !(1.0..=500.0).contains(&alt) {
                    return MAV_RESULT_DENIED;
                }
                self.takeoff_alt = alt;
                self.mode = FlightMode::Takeoff;
                self.say(MavSeverity::MAV_SEVERITY_INFO, format!("Takeoff to {alt:.1} m above home"));
                MAV_RESULT_ACCEPTED
            }
            MavCmd::MAV_CMD_DO_SET_MODE => {
                let mode = px4::decode(px4::pack(c.param2 as u8, c.param3 as u8));
                if matches!(mode, FlightMode::Unknown | FlightMode::Termination) {
                    return MAV_RESULT_UNSUPPORTED;
                }
                if mode == FlightMode::Mission && faults.gps_lost {
                    self.say(MavSeverity::MAV_SEVERITY_CRITICAL, "Mission denied: no valid global position");
                    return MAV_RESULT_DENIED;
                }
                if mode == FlightMode::Mission && self.mission.is_empty() {
                    self.say(MavSeverity::MAV_SEVERITY_CRITICAL, "Mission rejected: no valid mission available");
                    return MAV_RESULT_DENIED;
                }
                if mode == FlightMode::Mission && self.mode != FlightMode::Mission {
                    self.mission_wp = 0;
                    self.mission_speed = self.p("MPC_XY_CRUISE");
                    self.trigger_dist = 0.0;
                }
                self.mode = mode;
                MAV_RESULT_ACCEPTED
            }
            MavCmd::MAV_CMD_DO_GIMBAL_MANAGER_PITCHYAW => {
                if !c.param1.is_finite() || !c.param2.is_finite() {
                    return MAV_RESULT_DENIED;
                }
                self.gimbal_target = (c.param1.clamp(-90.0, 30.0), c.param2.clamp(-180.0, 180.0));
                MAV_RESULT_ACCEPTED
            }
            MavCmd::MAV_CMD_IMAGE_START_CAPTURE => {
                self.pending_images += c.param3.max(1.0) as u32;
                MAV_RESULT_ACCEPTED
            }
            MavCmd::MAV_CMD_VIDEO_START_CAPTURE => {
                self.recording = true;
                self.say(MavSeverity::MAV_SEVERITY_INFO, "Camera: recording started");
                MAV_RESULT_ACCEPTED
            }
            MavCmd::MAV_CMD_VIDEO_STOP_CAPTURE => {
                self.recording = false;
                self.say(MavSeverity::MAV_SEVERITY_INFO, "Camera: recording stopped");
                MAV_RESULT_ACCEPTED
            }
            MavCmd::MAV_CMD_REQUEST_MESSAGE if (c.param1 - 148.0).abs() < 0.5 => {
                self.send_version = true;
                MAV_RESULT_ACCEPTED
            }
            MavCmd::MAV_CMD_DO_FLIGHTTERMINATION if c.param1 > 0.5 => {
                self.armed = false;
                self.mode = FlightMode::Termination;
                if !self.on_ground {
                    self.falling = true;
                }
                self.say(MavSeverity::MAV_SEVERITY_EMERGENCY, "Flight termination active");
                MAV_RESULT_ACCEPTED
            }
            _ => MAV_RESULT_UNSUPPORTED,
        }
    }
}

impl VehicleSim {
    /// PX4's side of the MAVLink mission protocol. Returns the replies to send.
    fn mission_protocol(&mut self, m: &MavMessage, sys: u8, f: &Faults) -> Vec<MavMessage> {
        let ack = |t: MavMissionResult| MavMessage::MISSION_ACK(MISSION_ACK_DATA { target_system: 255, target_component: 190, mavtype: t });
        let request = |seq: u16| MavMessage::MISSION_REQUEST_INT(MISSION_REQUEST_INT_DATA { seq, target_system: 255, target_component: 190 });
        match m {
            MavMessage::MISSION_COUNT(c) if c.target_system == sys => {
                if c.count == 0 {
                    self.mission.clear();
                    self.upload = None;
                    return vec![ack(MavMissionResult::MAV_MISSION_ACCEPTED)];
                }
                self.upload = Some(vec![None; c.count as usize]);
                vec![request(0)]
            }
            MavMessage::MISSION_ITEM_INT(it) if it.target_system == sys => {
                let Some(buf) = self.upload.as_mut() else { return vec![] };
                let next = buf.iter().position(|x| x.is_none()).unwrap_or(buf.len());
                if it.seq as usize != next {
                    return vec![request(next as u16)];
                }
                buf[next] = Some(it.clone());
                if next + 1 < buf.len() {
                    return vec![request(next as u16 + 1)];
                }
                let items: Vec<_> = self.upload.take().unwrap().into_iter().flatten().collect();
                let n = items.len();
                self.mission = items;
                self.mission_wp = 0;
                self.say(MavSeverity::MAV_SEVERITY_INFO, format!("Mission uploaded: {n} items"));
                vec![ack(MavMissionResult::MAV_MISSION_ACCEPTED)]
            }
            MavMessage::MISSION_REQUEST_LIST(r) if r.target_system == sys => {
                vec![MavMessage::MISSION_COUNT(MISSION_COUNT_DATA { count: self.mission.len() as u16, target_system: 255, target_component: 190 })]
            }
            MavMessage::MISSION_REQUEST_INT(r) if r.target_system == sys => match self.mission.get(r.seq as usize) {
                Some(it) => {
                    let mut it = it.clone();
                    if f.corrupt_readback && it.command == MavCmd::MAV_CMD_NAV_WAYPOINT {
                        it.z += 7.0;
                    }
                    it.target_system = 255;
                    it.target_component = 190;
                    vec![MavMessage::MISSION_ITEM_INT(it)]
                }
                None => vec![ack(MavMissionResult::MAV_MISSION_INVALID_SEQUENCE)],
            },
            MavMessage::MISSION_CLEAR_ALL(c) if c.target_system == sys => {
                self.mission.clear();
                vec![ack(MavMissionResult::MAV_MISSION_ACCEPTED)]
            }
            _ => vec![],
        }
    }
}

/// Running simulator. Inject faults through it; read the vehicle for assertions.
#[derive(Clone)]
pub struct SimHandle {
    pub faults: Arc<Mutex<Faults>>,
    pub vehicle: Arc<Mutex<VehicleSim>>,
    pub commands_received: Arc<Mutex<u32>>,
    pub signing: Arc<Mutex<signing::SimSigning>>,
    outbox: Arc<Mutex<Vec<MavMessage>>>,
}

impl SimHandle {
    /// Change a parameter as a setup tool would, and announce it (PARAM_VALUE).
    pub fn set_param(&self, name: &str, value: f32) {
        let mut v = self.vehicle.lock().unwrap();
        let int = v.params.get(name).is_none_or(|p| p.1);
        v.params.insert(name.to_string(), (value, int));
        let (count, idx) = (v.params.len() as u16, v.params.keys().position(|k| k == name).unwrap_or(0) as u16);
        self.outbox.lock().unwrap().push(param_value(name, value, int, idx, count));
    }
}

struct Radio {
    sock: Arc<UdpSocket>,
    target: std::net::SocketAddr,
    enc: Mutex<Encoder>,
    link_id: u8,
    signing: Arc<Mutex<signing::SimSigning>>,
}

impl Radio {
    /// The encoded frame, signed when the aircraft signs.
    fn bytes(&self, m: &MavMessage) -> Vec<u8> {
        let raw = self.enc.lock().unwrap().encode(m);
        self.signing.lock().unwrap().outgoing(raw, self.link_id)
    }
}

/// Start the simulator. It runs until the tokio runtime stops.
pub async fn spawn(cfg: SimConfig) -> std::io::Result<SimHandle> {
    let mut radios = Vec::new();
    let signing = Arc::new(Mutex::new(signing::SimSigning::default()));
    let outbox: Arc<Mutex<Vec<MavMessage>>> = Arc::default();
    let (rx_tx, mut rx) = mpsc::unbounded_channel::<(usize, Vec<u8>)>();
    for (i, t) in cfg.links.iter().enumerate() {
        let sock = Arc::new(UdpSocket::bind("127.0.0.1:0").await?);
        let target = tokio::net::lookup_host(t)
            .await?
            .next()
            .ok_or_else(|| std::io::Error::other(format!("cannot resolve {t}")))?;
        let s2 = sock.clone();
        let tx = rx_tx.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 65536];
            loop {
                match s2.recv_from(&mut buf).await {
                    Ok((n, _)) => {
                        let _ = tx.send((i, buf[..n].to_vec()));
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(5)).await,
                }
            }
        });
        radios.push(Radio { sock, target, enc: Mutex::new(Encoder::new(cfg.system_id, 1)), link_id: i as u8, signing: signing.clone() });
    }
    let faults = Arc::new(Mutex::new(Faults { link_down: vec![false; radios.len()], ..Default::default() }));
    let vehicle = Arc::new(Mutex::new({
        let mut v = VehicleSim::new();
        v.home_lat = cfg.home_lat;
        v.home_lon = cfg.home_lon;
        v
    }));
    let commands_received = Arc::new(Mutex::new(0u32));
    if let Some(vc) = cfg.video.clone() {
        let home = video::Home { lat: cfg.home_lat, lon: cfg.home_lon, alt_amsl: cfg.home_alt_amsl as f64, system_id: cfg.system_id };
        let (v, f) = (vehicle.clone(), faults.clone());
        tokio::spawn(async move {
            if let Err(e) = video::run(vc, home, v, f).await {
                eprintln!("px4sim: video stopped: {e}");
            }
        });
    }
    let handle = SimHandle {
        faults: faults.clone(),
        vehicle: vehicle.clone(),
        commands_received: commands_received.clone(),
        signing: signing.clone(),
        outbox: outbox.clone(),
    };

    tokio::spawn(async move {
        let dt = 0.02f32;
        let mut iv = tokio::time::interval(Duration::from_millis(20));
        let mut tick: u64 = 0;
        let mut last_gcs_hb = Instant::now();
        loop {
            iv.tick().await;
            tick += 1;
            let f = faults.lock().unwrap().clone();
            let up = |i: usize| !f.link_down.get(i).copied().unwrap_or(false);
            let sign_cfg = vehicle.lock().unwrap().p("MAV_SIGN_CFG");
            signing.lock().unwrap().cfg = sign_cfg;

            // Incoming.
            while let Ok((i, bytes)) = rx.try_recv() {
                if !up(i) {
                    continue;
                }
                for fr in decode_datagram(&bytes) {
                    // Unsigned or wrongly signed frames are dropped when signing is enforced.
                    if !signing.lock().unwrap().accept(&fr, cfg.system_id) {
                        continue;
                    }
                    match fr.msg {
                        Some(MavMessage::HEARTBEAT(h)) if h.mavtype == MavType::MAV_TYPE_GCS => {
                            last_gcs_hb = Instant::now();
                            let mut v = vehicle.lock().unwrap();
                            if v.gcs_lost {
                                v.gcs_lost = false;
                                v.say(MavSeverity::MAV_SEVERITY_INFO, "Data link regained");
                            }
                        }
                        Some(MavMessage::TIMESYNC(t)) if t.tc1 == 0 => {
                            let now_ns = vehicle.lock().unwrap().boot.elapsed().as_nanos() as i64 + 1;
                            let m = MavMessage::TIMESYNC(TIMESYNC_DATA { tc1: now_ns, ts1: t.ts1 });
                            let r = &mut radios[i];
                            let _ = r.sock.try_send_to(&r.bytes(&m), r.target);
                        }
                        Some(m @ (MavMessage::MISSION_COUNT(_)
                        | MavMessage::MISSION_ITEM_INT(_)
                        | MavMessage::MISSION_REQUEST_LIST(_)
                        | MavMessage::MISSION_REQUEST_INT(_)
                        | MavMessage::MISSION_CLEAR_ALL(_))) => {
                            let replies = vehicle.lock().unwrap().mission_protocol(&m, cfg.system_id, &f);
                            let r = &mut radios[i];
                            for reply in replies {
                                let _ = r.sock.try_send_to(&r.bytes(&reply), r.target);
                            }
                        }
                        Some(MavMessage::PARAM_REQUEST_READ(rq)) if rq.target_system == cfg.system_id => {
                            let v = vehicle.lock().unwrap();
                            let name = rq.param_id.to_str().unwrap_or("").trim_end_matches('\0').to_string();
                            let count = v.params.len() as u16;
                            if let Some((idx, (_, (val, int)))) = v.params.iter().enumerate().find(|(_, (k, _))| **k == name) {
                                let m = param_value(&name, *val, *int, idx as u16, count);
                                let r = &mut radios[i];
                                let _ = r.sock.try_send_to(&r.bytes(&m), r.target);
                            }
                        }
                        Some(MavMessage::PARAM_REQUEST_LIST(rq)) if rq.target_system == cfg.system_id => {
                            let v = vehicle.lock().unwrap();
                            let count = v.params.len() as u16;
                            for (idx, (name, (val, int))) in v.params.iter().enumerate() {
                                let m = param_value(name, *val, *int, idx as u16, count);
                                let r = &mut radios[i];
                                let _ = r.sock.try_send_to(&r.bytes(&m), r.target);
                            }
                        }
                        Some(MavMessage::COMMAND_LONG(c)) if c.target_system == cfg.system_id => {
                            // Counts commands that act on the aircraft; information requests
                            // (MAV_CMD_REQUEST_MESSAGE) change nothing and are not counted.
                            if c.command != MavCmd::MAV_CMD_REQUEST_MESSAGE {
                                *commands_received.lock().unwrap() += 1;
                            }
                            if f.ignore_commands {
                                continue;
                            }
                            let result = vehicle.lock().unwrap().handle_command(&c, &f, cfg.home_alt_amsl);
                            let ack = MavMessage::COMMAND_ACK(COMMAND_ACK_DATA { command: c.command, result });
                            let r = &mut radios[i];
                            let _ = r.sock.try_send_to(&r.bytes(&ack), r.target);
                        }
                        _ => {}
                    }
                }
            }

            // Physics and GCS-loss failsafe.
            let msgs = {
                let mut v = vehicle.lock().unwrap();
                v.step(dt, &f, cfg.battery_drain);
                let loss_t = v.p("COM_DL_LOSS_T");
                if v.armed && !v.on_ground && !v.gcs_lost && last_gcs_hb.elapsed().as_secs_f32() > loss_t {
                    v.gcs_lost = true;
                    v.say(MavSeverity::MAV_SEVERITY_CRITICAL, "Connection to ground station lost");
                    // NAV_DLL_ACT: 0 none, 1 hold, 2 return, 3 land.
                    if let Some(m) = VehicleSim::link_loss_mode(v.p("NAV_DLL_ACT")) {
                        v.say(MavSeverity::MAV_SEVERITY_WARNING, format!("Failsafe activated: {m:?}"));
                        v.mode = m;
                    }
                }
                telemetry(&mut v, &cfg, &f, tick)
            };
            let mut msgs = msgs;
            msgs.extend(outbox.lock().unwrap().drain(..));
            for (i, r) in radios.iter_mut().enumerate() {
                if !up(i) {
                    continue;
                }
                for m in &msgs {
                    let _ = r.sock.try_send_to(&r.bytes(m), r.target);
                }
            }
        }
    });
    Ok(handle)
}

/// Messages due on this 50 Hz tick.
fn telemetry(v: &mut VehicleSim, cfg: &SimConfig, f: &Faults, tick: u64) -> Vec<MavMessage> {
    let every = |hz: u64| tick.is_multiple_of(50 / hz);
    let mut out = Vec::new();
    let boot_ms = v.boot.elapsed().as_millis() as u32;
    for (sev, text) in v.statustext.drain(..) {
        out.push(MavMessage::STATUSTEXT(STATUSTEXT_DATA { severity: sev, text: text.as_str().into() }));
    }
    if std::mem::take(&mut v.send_version) {
        out.push(MavMessage::AUTOPILOT_VERSION(AUTOPILOT_VERSION_DATA { flight_sw_version: FLIGHT_SW_VERSION, ..Default::default() }));
    }
    for _ in 0..std::mem::take(&mut v.pending_triggers) {
        v.trigger_seq += 1;
        out.push(MavMessage::CAMERA_TRIGGER(CAMERA_TRIGGER_DATA { time_usec: boot_ms as u64 * 1000, seq: v.trigger_seq }));
    }
    for _ in 0..std::mem::take(&mut v.pending_images) {
        v.images += 1;
        out.push(MavMessage::CAMERA_IMAGE_CAPTURED(CAMERA_IMAGE_CAPTURED_DATA {
            time_boot_ms: boot_ms,
            image_index: v.images as i32,
            capture_result: MavBool::MAV_BOOL_TRUE,
            ..Default::default()
        }));
    }
    if every(5) {
        // Quaternion from pitch then yaw (gimbal frame relative to the vehicle).
        let (hp, hy) = (v.gimbal.0.to_radians() / 2.0, v.gimbal.1.to_radians() / 2.0);
        out.push(MavMessage::GIMBAL_DEVICE_ATTITUDE_STATUS(GIMBAL_DEVICE_ATTITUDE_STATUS_DATA {
            time_boot_ms: boot_ms,
            q: [hy.cos() * hp.cos(), -hy.sin() * hp.sin(), hy.cos() * hp.sin(), hy.sin() * hp.cos()],
            // Says so explicitly, as the standard asks of new gimbals.
            flags: GimbalDeviceFlags::GIMBAL_DEVICE_FLAGS_YAW_IN_VEHICLE_FRAME,
            ..Default::default()
        }));
    }
    if every(1) {
        out.push(MavMessage::CAMERA_CAPTURE_STATUS(CAMERA_CAPTURE_STATUS_DATA {
            time_boot_ms: boot_ms,
            video_status: u8::from(v.recording),
            ..Default::default()
        }));
    }
    if every(1) && !v.mission.is_empty() {
        out.push(MavMessage::MISSION_CURRENT(MISSION_CURRENT_DATA { seq: v.mission_wp.min(v.mission.len().saturating_sub(1)) as u16 }));
    }
    if every(1) {
        let (main, sub) = px4::encode(v.mode).unwrap_or((px4::main_mode::TERMINATION, 0));
        let mut base = MavModeFlag::MAV_MODE_FLAG_CUSTOM_MODE_ENABLED;
        if v.armed {
            base |= MavModeFlag::MAV_MODE_FLAG_SAFETY_ARMED;
        }
        out.push(MavMessage::HEARTBEAT(HEARTBEAT_DATA {
            custom_mode: px4::pack(main, sub),
            mavtype: MavType::MAV_TYPE_QUADROTOR,
            autopilot: MavAutopilot::MAV_AUTOPILOT_PX4,
            base_mode: base,
            system_status: if v.armed { MavState::MAV_STATE_ACTIVE } else { MavState::MAV_STATE_STANDBY },
            mavlink_version: 3,
        }));
        out.push(MavMessage::HOME_POSITION(HOME_POSITION_DATA {
            latitude: (cfg.home_lat * 1e7) as i32,
            longitude: (cfg.home_lon * 1e7) as i32,
            altitude: (cfg.home_alt_amsl * 1000.0) as i32,
            q: [1.0, 0.0, 0.0, 0.0],
            ..Default::default()
        }));
        let pct = v.battery_pct(f);
        let cell = 3.5 + 0.7 * pct / 100.0 - 0.003 * v.current_a();
        let mut voltages = [u16::MAX; 10];
        for (i, c) in voltages.iter_mut().take(4).enumerate() {
            *c = ((cell + 0.004 * i as f32) * 1000.0) as u16;
        }
        out.push(MavMessage::BATTERY_STATUS(BATTERY_STATUS_DATA {
            current_consumed: v.used_mah as i32,
            energy_consumed: -1,
            temperature: i16::MAX,
            voltages,
            current_battery: (v.current_a() * 100.0) as i16,
            id: 0,
            battery_function: MavBatteryFunction::MAV_BATTERY_FUNCTION_ALL,
            mavtype: MavBatteryType::MAV_BATTERY_TYPE_LIPO,
            battery_remaining: pct as i8,
        }));
    }
    if every(10) {
        let lat = cfg.home_lat + v.n as f64 / 111_320.0;
        let lon = cfg.home_lon + v.e as f64 / (111_320.0 * cfg.home_lat.to_radians().cos());
        let hdg = (v.yaw.to_degrees().rem_euclid(360.0) * 100.0) as u16;
        out.push(MavMessage::GLOBAL_POSITION_INT(GLOBAL_POSITION_INT_DATA {
            time_boot_ms: boot_ms,
            lat: (lat * 1e7) as i32,
            lon: (lon * 1e7) as i32,
            alt: ((cfg.home_alt_amsl + v.up) * 1000.0) as i32,
            relative_alt: (v.up * 1000.0) as i32,
            vx: (v.vn * 100.0) as i16,
            vy: (v.ve * 100.0) as i16,
            vz: (-v.vu * 100.0) as i16,
            hdg,
        }));
    }
    if every(25) {
        out.push(MavMessage::ATTITUDE(ATTITUDE_DATA {
            time_boot_ms: boot_ms,
            roll: v.roll,
            pitch: v.pitch,
            yaw: v.yaw,
            ..Default::default()
        }));
    }
    if every(5) {
        out.push(MavMessage::VFR_HUD(VFR_HUD_DATA {
            airspeed: v.vn.hypot(v.ve),
            groundspeed: v.vn.hypot(v.ve),
            alt: cfg.home_alt_amsl + v.up,
            climb: v.vu,
            heading: v.yaw.to_degrees().rem_euclid(360.0) as i16,
            throttle: if v.armed { if v.on_ground { 10 } else { 48 } } else { 0 },
        }));
        let (fix, sats, eph) = if f.gps_lost {
            (GpsFixType::GPS_FIX_TYPE_NO_FIX, 3, 9999)
        } else {
            (GpsFixType::GPS_FIX_TYPE_3D_FIX, 14, 70)
        };
        out.push(MavMessage::GPS_RAW_INT(GPS_RAW_INT_DATA {
            time_usec: boot_ms as u64 * 1000,
            fix_type: fix,
            satellites_visible: sats,
            eph,
            epv: 120,
            ..Default::default()
        }));
    }
    if every(2) {
        use MavSysStatusSensor as S;
        let present = S::MAV_SYS_STATUS_SENSOR_3D_GYRO
            | S::MAV_SYS_STATUS_SENSOR_3D_ACCEL
            | S::MAV_SYS_STATUS_SENSOR_3D_MAG
            | S::MAV_SYS_STATUS_SENSOR_ABSOLUTE_PRESSURE
            | S::MAV_SYS_STATUS_SENSOR_GPS
            | S::MAV_SYS_STATUS_AHRS
            | S::MAV_SYS_STATUS_SENSOR_BATTERY
            | S::MAV_SYS_STATUS_PREARM_CHECK;
        let mut health = present;
        if f.gps_lost {
            health.remove(S::MAV_SYS_STATUS_SENSOR_GPS | S::MAV_SYS_STATUS_PREARM_CHECK);
        }
        if f.ekf_fail {
            health.remove(S::MAV_SYS_STATUS_AHRS | S::MAV_SYS_STATUS_PREARM_CHECK);
        }
        let pct = v.battery_pct(f);
        out.push(MavMessage::SYS_STATUS(SYS_STATUS_DATA {
            onboard_control_sensors_present: present,
            onboard_control_sensors_enabled: present,
            onboard_control_sensors_health: health,
            load: 350,
            voltage_battery: ((4.0 * (3.5 + 0.7 * pct / 100.0) - 0.012 * v.current_a()) * 1000.0) as u16,
            current_battery: (v.current_a() * 100.0) as i16,
            battery_remaining: pct as i8,
            ..Default::default()
        }));
        out.push(MavMessage::EXTENDED_SYS_STATE(EXTENDED_SYS_STATE_DATA {
            vtol_state: MavVtolState::MAV_VTOL_STATE_UNDEFINED,
            landed_state: if v.on_ground {
                MavLandedState::MAV_LANDED_STATE_ON_GROUND
            } else if v.mode == FlightMode::Takeoff {
                MavLandedState::MAV_LANDED_STATE_TAKEOFF
            } else if v.vu < -0.5 && matches!(v.mode, FlightMode::Land | FlightMode::Return) {
                MavLandedState::MAV_LANDED_STATE_LANDING
            } else {
                MavLandedState::MAV_LANDED_STATE_IN_AIR
            },
        }));
    }
    out
}
