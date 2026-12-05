//! Flight command -> MAVLink COMMAND_LONG for PX4 (the same commands QGroundControl's PX4
//! plugin sends). Mode changes use MAV_CMD_DO_SET_MODE with PX4 custom modes.

use skywin_proto::api::{FlightCommand, FlightMode, PayloadCommand, Text};
use skywin_proto::mavlink::dialects::common::*;
use skywin_proto::px4;
use skywin_vehicle::Vehicle;

/// PX4's magic number that forces a disarm even in flight.
pub const FORCE_DISARM_MAGIC: f32 = 21196.0;

pub const TAKEOFF_MIN_M: f32 = 2.0;
pub const TAKEOFF_MAX_M: f32 = 500.0;

fn long(target: u8, command: MavCmd, p: [f32; 7]) -> COMMAND_LONG_DATA {
    COMMAND_LONG_DATA {
        param1: p[0],
        param2: p[1],
        param3: p[2],
        param4: p[3],
        param5: p[4],
        param6: p[5],
        param7: p[6],
        command,
        target_system: target,
        target_component: 1,
        confirmation: 0,
    }
}

fn set_mode(target: u8, mode: FlightMode) -> Result<COMMAND_LONG_DATA, String> {
    let (main, sub) = px4::encode(mode).ok_or_else(|| format!("mode {mode:?} cannot be commanded"))?;
    let custom = MavModeFlag::MAV_MODE_FLAG_CUSTOM_MODE_ENABLED.bits() as f32;
    Ok(long(target, MavCmd::MAV_CMD_DO_SET_MODE, [custom, main as f32, sub as f32, 0.0, 0.0, 0.0, 0.0]))
}

/// Build the MAVLink command. `Err` explains why it is not valid now.
pub fn to_mavlink(target: u8, cmd: &FlightCommand, v: &Vehicle) -> Result<COMMAND_LONG_DATA, String> {
    let nan = f32::NAN;
    Ok(match cmd {
        FlightCommand::Arm => long(target, MavCmd::MAV_CMD_COMPONENT_ARM_DISARM, [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
        FlightCommand::Disarm => long(target, MavCmd::MAV_CMD_COMPONENT_ARM_DISARM, [0.0; 7]),
        FlightCommand::ForceDisarm => {
            long(target, MavCmd::MAV_CMD_COMPONENT_ARM_DISARM, [0.0, FORCE_DISARM_MAGIC, 0.0, 0.0, 0.0, 0.0, 0.0])
        }
        FlightCommand::Takeoff { altitude_m } => {
            // PX4 takes the takeoff altitude as AMSL in param7.
            let home_amsl = v
                .home
                .as_ref()
                .map(|h| h.alt_amsl_m)
                .or_else(|| Some(v.alt_amsl_m? - v.alt_rel_m?))
                .ok_or("home altitude unknown: wait for a position and home before take-off")?;
            long(target, MavCmd::MAV_CMD_NAV_TAKEOFF, [-1.0, 0.0, 0.0, nan, nan, nan, home_amsl + altitude_m])
        }
        FlightCommand::Land => set_mode(target, FlightMode::Land)?,
        FlightCommand::ReturnToLaunch => set_mode(target, FlightMode::Return)?,
        FlightCommand::Hold => set_mode(target, FlightMode::Hold)?,
        FlightCommand::StartMission => set_mode(target, FlightMode::Mission)?,
        FlightCommand::SetMode { mode } => set_mode(target, *mode)?,
        FlightCommand::FlightTermination => {
            long(target, MavCmd::MAV_CMD_DO_FLIGHTTERMINATION, [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0])
        }
    })
}

/// MAVLink camera component (MAV_COMP_ID_CAMERA); the gimbal manager runs on the autopilot.
pub const CAMERA_COMPONENT: u8 = 100;

/// Camera and gimbal commands: gimbal manager v2 and the MAVLink camera protocol.
pub fn payload_to_mavlink(target: u8, cmd: &PayloadCommand) -> COMMAND_LONG_DATA {
    let nan = f32::NAN;
    let gimbal = |pitch: f32, yaw: f32| {
        // param5 flags 0: yaw relative to the vehicle; param7 gimbal device id 0 = all.
        long(target, MavCmd::MAV_CMD_DO_GIMBAL_MANAGER_PITCHYAW, [pitch.clamp(-90.0, 30.0), yaw.clamp(-180.0, 180.0), nan, nan, 0.0, 0.0, 0.0])
    };
    let camera = |command: MavCmd, p: [f32; 7]| COMMAND_LONG_DATA { target_component: CAMERA_COMPONENT, ..long(target, command, p) };
    match cmd {
        PayloadCommand::Point { pitch_deg, yaw_deg } => gimbal(*pitch_deg, *yaw_deg),
        PayloadCommand::Center => gimbal(0.0, 0.0),
        PayloadCommand::LookDown => gimbal(-90.0, 0.0),
        // param3 = 1: one image.
        PayloadCommand::TakePhoto => camera(MavCmd::MAV_CMD_IMAGE_START_CAPTURE, [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0]),
        PayloadCommand::StartRecording => camera(MavCmd::MAV_CMD_VIDEO_START_CAPTURE, [0.0; 7]),
        PayloadCommand::StopRecording => camera(MavCmd::MAV_CMD_VIDEO_STOP_CAPTURE, [0.0; 7]),
    }
}

/// State rules the core applies before anything is sent.
pub fn validate(cmd: &FlightCommand, v: &Vehicle) -> Result<(), Text> {
    match cmd {
        FlightCommand::Disarm if v.airborne() => Err(Text::new("the aircraft may be airborne: land first, or use Force disarm (tier 3)")),
        FlightCommand::Takeoff { altitude_m } if !(TAKEOFF_MIN_M..=TAKEOFF_MAX_M).contains(altitude_m) || altitude_m.is_nan() => Err(
            Text::new("take-off altitude must be {min}–{max} above home").var("min", TAKEOFF_MIN_M.to_string()).var("max", format!("{TAKEOFF_MAX_M} m")),
        ),
        FlightCommand::Takeoff { .. } if v.armed != Some(true) => Err(Text::new("arm the aircraft before take-off")),
        FlightCommand::Arm if v.armed == Some(true) => Err(Text::new("already armed")),
        FlightCommand::SetMode { mode } if px4::encode(*mode).is_none() => Err(Text::new("mode {mode} cannot be commanded").var("mode", format!("{mode:?}"))),
        _ => Ok(()),
    }
}

/// Plain-language effect for the confirmation dialog, and the red warning for tier 3.
pub fn effect(cmd: &FlightCommand, v: &Vehicle, name: &str) -> (Text, Option<Text>) {
    let dist = v.distance_home_m().map(|d| if d >= 1000.0 { format!("{:.1} km", d / 1000.0) } else { format!("{d:.0} m") });
    let e = |tpl: Text| tpl.var("name", name);
    match cmd {
        FlightCommand::Arm => (e(Text::new("Arm the motors on {name}. Propellers may start spinning.")), None),
        FlightCommand::Disarm => (e(Text::new("Disarm the motors on {name}.")), None),
        FlightCommand::Takeoff { altitude_m } => (
            e(Text::new("{name} takes off, climbs to {alt} above home and holds there.").var("alt", format!("{altitude_m:.0} m"))),
            None,
        ),
        FlightCommand::Land => (
            e(match v.alt_rel_m {
                Some(a) => Text::new("{name} lands at its current position (now {alt} above home).").var("alt", format!("{a:.0} m")),
                None => Text::new("{name} lands at its current position."),
            }),
            None,
        ),
        FlightCommand::ReturnToLaunch => (
            e(match dist {
                Some(d) => Text::new("{name} returns home ({dist} away) at PX4's configured return altitude and lands.").var("dist", d),
                None => Text::new("{name} returns home at PX4's configured return altitude and lands."),
            }),
            None,
        ),
        FlightCommand::Hold => (e(Text::new("{name} stops and holds its current position and altitude.")), None),
        FlightCommand::StartMission => (e(Text::new("{name} flies the mission loaded on the aircraft.")), None),
        FlightCommand::SetMode { mode } => (e(Text::new("Switch {name} to {mode} mode.").var("mode", format!("{mode:?}"))), None),
        FlightCommand::ForceDisarm => (
            e(Text::new("Stop all motors on {name} immediately.")),
            Some(if v.airborne() {
                Text::new("The aircraft is or may be airborne: it will fall.")
            } else {
                Text::new("Motors stop at once, whatever the aircraft is doing.")
            }),
        ),
        FlightCommand::FlightTermination => (
            e(Text::new("Flight termination on {name}: PX4 cuts the outputs (and fires the parachute if fitted).")),
            Some(Text::new("The flight cannot be recovered after this. Use only to prevent harm.")),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skywin_proto::api::Home;

    fn ground() -> Vehicle {
        let mut v = Vehicle::default();
        v.armed = Some(false);
        v.landed = Some(skywin_proto::api::LandedState::OnGround);
        v.home = Some(Home { lat: 9.0, lon: 38.0, alt_amsl_m: 2355.0 });
        v
    }

    #[test]
    fn takeoff_altitude_is_amsl() {
        let mut v = ground();
        v.armed = Some(true);
        let c = to_mavlink(1, &FlightCommand::Takeoff { altitude_m: 20.0 }, &v).unwrap();
        assert_eq!(c.command, MavCmd::MAV_CMD_NAV_TAKEOFF);
        assert_eq!(c.param7, 2375.0);
        v.home = None;
        assert!(to_mavlink(1, &FlightCommand::Takeoff { altitude_m: 20.0 }, &v).is_err());
    }

    #[test]
    fn rtl_is_px4_auto_rtl() {
        let c = to_mavlink(3, &FlightCommand::ReturnToLaunch, &ground()).unwrap();
        assert_eq!((c.command, c.param1, c.param2, c.param3), (MavCmd::MAV_CMD_DO_SET_MODE, 1.0, 4.0, 5.0));
        assert_eq!((c.target_system, c.target_component), (3, 1));
    }

    #[test]
    fn force_disarm_uses_magic() {
        let c = to_mavlink(1, &FlightCommand::ForceDisarm, &ground()).unwrap();
        assert_eq!((c.param1, c.param2), (0.0, FORCE_DISARM_MAGIC));
    }

    #[test]
    fn state_rules() {
        let mut v = ground();
        assert!(validate(&FlightCommand::Disarm, &v).is_ok());
        assert!(validate(&FlightCommand::Takeoff { altitude_m: 20.0 }, &v).is_err(), "not armed");
        v.armed = Some(true);
        v.landed = Some(skywin_proto::api::LandedState::InAir);
        assert!(validate(&FlightCommand::Disarm, &v).unwrap_err().render().contains("Force disarm"));
        assert!(validate(&FlightCommand::ForceDisarm, &v).is_ok());
        assert!(validate(&FlightCommand::Takeoff { altitude_m: 900.0 }, &v).is_err());
        assert!(validate(&FlightCommand::SetMode { mode: FlightMode::Unknown }, &v).is_err());
        // Unknown landed state counts as airborne for disarm.
        let unknown = Vehicle::default();
        assert!(validate(&FlightCommand::Disarm, &unknown).is_err());
    }

    #[test]
    fn payload_commands() {
        let c = payload_to_mavlink(1, &PayloadCommand::Point { pitch_deg: -200.0, yaw_deg: 45.0 });
        assert_eq!((c.command, c.param1, c.param2, c.target_component), (MavCmd::MAV_CMD_DO_GIMBAL_MANAGER_PITCHYAW, -90.0, 45.0, 1));
        let c = payload_to_mavlink(1, &PayloadCommand::TakePhoto);
        assert_eq!((c.command, c.param3, c.target_component), (MavCmd::MAV_CMD_IMAGE_START_CAPTURE, 1.0, CAMERA_COMPONENT));
    }

    #[test]
    fn tier3_effects_carry_a_warning() {
        let (_, w) = effect(&FlightCommand::FlightTermination, &ground(), "SW-01");
        assert!(w.is_some());
        let (_, w) = effect(&FlightCommand::Hold, &ground(), "SW-01");
        assert!(w.is_none());
    }
}
