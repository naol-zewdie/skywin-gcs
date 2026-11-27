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
    /// PX4 COM_DL_LOSS_T: GCS heartbeat loss before the link-loss failsafe.
    pub gcs_loss_s: f32,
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
            gcs_loss_s: 10.0,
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
}

const RTL_ALT: f32 = 30.0;
const CRUISE: f32 = 8.0;
const CLIMB: f32 = 2.5;
const DESCENT: f32 = 1.2;
const CAPACITY_MAH: f32 = 5000.0;
const LOW_BATT: f32 = 20.0;
const CRIT_BATT: f32 = 12.0;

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
        }
    }

    fn say(&mut self, sev: MavSeverity, text: impl Into<String>) {
        self.statustext.push((sev, text.into()));
    }

    pub fn battery_pct(&self, faults: &Faults) -> f32 {
        faults.battery_pct.unwrap_or((100.0 * (1.0 - self.used_mah / CAPACITY_MAH)).clamp(0.0, 100.0))
    }

    fn current_a(&self) -> f32 {
        if !self.armed {
            0.4
        } else if self.on_ground {
            3.0
        } else {
            16.0 + 2.0 * (self.vn.hypot(self.ve) / CRUISE) + 3.0 * self.vu.max(0.0)
        }
    }

    /// Demo mission: a 150 m square at 30 m around home.
    fn mission() -> [(f32, f32); 5] {
        [(60.0, 0.0), (60.0, 150.0), (-90.0, 150.0), (-90.0, 0.0), (0.0, 0.0)]
    }

    fn step(&mut self, dt: f32, faults: &Faults, drain: f32) {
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

        // Failsafes (simplified PX4 behaviour).
        let pct = self.battery_pct(faults);
        if !self.on_ground {
            if pct <= CRIT_BATT && !self.crit_batt_acted {
                self.crit_batt_acted = true;
                self.say(MavSeverity::MAV_SEVERITY_CRITICAL, "Critical battery level! Executing RTL");
                self.mode = FlightMode::Return;
            } else if pct <= LOW_BATT && !self.low_batt_warned {
                self.low_batt_warned = true;
                self.say(MavSeverity::MAV_SEVERITY_WARNING, "Low battery level! Return advised");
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
                tu = if self.up < self.takeoff_alt - 0.3 { CLIMB.min((self.takeoff_alt - self.up) * 1.5 + 0.3) } else { 0.0 };
                if self.up >= self.takeoff_alt - 0.3 {
                    self.mode = FlightMode::Hold;
                    self.say(MavSeverity::MAV_SEVERITY_INFO, "Takeoff complete, holding");
                }
            }
            FlightMode::Mission => {
                let wps = Self::mission();
                let alt_err = RTL_ALT - self.up;
                tu = alt_err.clamp(-DESCENT, CLIMB);
                if let Some(&(wn, we)) = wps.get(self.mission_wp) {
                    let (a, b) = toward(wn - self.n, we - self.e, CRUISE);
                    tn = a;
                    te = b;
                    if (wn - self.n).hypot(we - self.e) < 2.0 {
                        self.say(MavSeverity::MAV_SEVERITY_INFO, format!("Reached waypoint {}", self.mission_wp + 1));
                        self.mission_wp += 1;
                        if self.mission_wp >= wps.len() {
                            self.say(MavSeverity::MAV_SEVERITY_INFO, "Mission finished, loitering");
                            self.mode = FlightMode::Hold;
                            self.mission_wp = 0;
                        }
                    }
                }
            }
            FlightMode::Return => {
                let d = self.n.hypot(self.e);
                if d > 1.5 && self.up < RTL_ALT - 0.5 {
                    tu = CLIMB;
                } else if d > 1.5 {
                    let (a, b) = toward(-self.n, -self.e, CRUISE);
                    tn = a;
                    te = b;
                } else {
                    tu = -DESCENT;
                }
            }
            FlightMode::Land => tu = -DESCENT,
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
                    if self.battery_pct(faults) < LOW_BATT {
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
                if mode == FlightMode::Mission {
                    self.mission_wp = 0;
                }
                self.mode = mode;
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

/// Running simulator. Inject faults through it; read the vehicle for assertions.
#[derive(Clone)]
pub struct SimHandle {
    pub faults: Arc<Mutex<Faults>>,
    pub vehicle: Arc<Mutex<VehicleSim>>,
    pub commands_received: Arc<Mutex<u32>>,
}

struct Radio {
    sock: Arc<UdpSocket>,
    target: std::net::SocketAddr,
    enc: Encoder,
}

/// Start the simulator. It runs until the tokio runtime stops.
pub async fn spawn(cfg: SimConfig) -> std::io::Result<SimHandle> {
    let mut radios = Vec::new();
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
        radios.push(Radio { sock, target, enc: Encoder::new(cfg.system_id, 1) });
    }
    let faults = Arc::new(Mutex::new(Faults { link_down: vec![false; radios.len()], ..Default::default() }));
    let vehicle = Arc::new(Mutex::new(VehicleSim::new()));
    let commands_received = Arc::new(Mutex::new(0u32));
    let handle = SimHandle { faults: faults.clone(), vehicle: vehicle.clone(), commands_received: commands_received.clone() };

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

            // Incoming.
            while let Ok((i, bytes)) = rx.try_recv() {
                if !up(i) {
                    continue;
                }
                for fr in decode_datagram(&bytes) {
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
                            let _ = r.sock.try_send_to(&r.enc.encode(&m), r.target);
                        }
                        Some(MavMessage::COMMAND_LONG(c)) if c.target_system == cfg.system_id => {
                            *commands_received.lock().unwrap() += 1;
                            if f.ignore_commands {
                                continue;
                            }
                            let result = vehicle.lock().unwrap().handle_command(&c, &f, cfg.home_alt_amsl);
                            let ack = MavMessage::COMMAND_ACK(COMMAND_ACK_DATA { command: c.command, result });
                            let r = &mut radios[i];
                            let _ = r.sock.try_send_to(&r.enc.encode(&ack), r.target);
                        }
                        _ => {}
                    }
                }
            }

            // Physics and GCS-loss failsafe.
            let msgs = {
                let mut v = vehicle.lock().unwrap();
                v.step(dt, &f, cfg.battery_drain);
                if v.armed && !v.on_ground && !v.gcs_lost && last_gcs_hb.elapsed().as_secs_f32() > cfg.gcs_loss_s {
                    v.gcs_lost = true;
                    v.say(MavSeverity::MAV_SEVERITY_CRITICAL, "Connection to ground station lost");
                    v.say(MavSeverity::MAV_SEVERITY_WARNING, "Failsafe activated: RTL");
                    v.mode = FlightMode::Return;
                }
                telemetry(&mut v, &cfg, &f, tick)
            };
            for (i, r) in radios.iter_mut().enumerate() {
                if !up(i) {
                    continue;
                }
                for m in &msgs {
                    let _ = r.sock.try_send_to(&r.enc.encode(m), r.target);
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
