//! PX4 flight modes. PX4 packs its mode into HEARTBEAT.custom_mode:
//! bits 16-23 = main mode, bits 24-31 = sub mode (px4_custom_mode.h).

use crate::api::FlightMode;

pub mod main_mode {
    pub const MANUAL: u8 = 1;
    pub const ALTCTL: u8 = 2;
    pub const POSCTL: u8 = 3;
    pub const AUTO: u8 = 4;
    pub const ACRO: u8 = 5;
    pub const OFFBOARD: u8 = 6;
    pub const STABILIZED: u8 = 7;
    pub const TERMINATION: u8 = 10;
}

pub mod auto_sub_mode {
    pub const READY: u8 = 1;
    pub const TAKEOFF: u8 = 2;
    pub const LOITER: u8 = 3;
    pub const MISSION: u8 = 4;
    pub const RTL: u8 = 5;
    pub const LAND: u8 = 6;
    pub const PRECLAND: u8 = 9;
}

pub fn pack(main: u8, sub: u8) -> u32 {
    ((main as u32) << 16) | ((sub as u32) << 24)
}

pub fn unpack(custom_mode: u32) -> (u8, u8) {
    (((custom_mode >> 16) & 0xFF) as u8, ((custom_mode >> 24) & 0xFF) as u8)
}

/// Decode a PX4 custom mode. Anything not recognised is `Unknown` (never guessed).
pub fn decode(custom_mode: u32) -> FlightMode {
    use auto_sub_mode as s;
    use main_mode as m;
    match unpack(custom_mode) {
        (m::MANUAL, _) => FlightMode::Manual,
        (m::ALTCTL, _) => FlightMode::Altitude,
        (m::POSCTL, _) => FlightMode::Position,
        (m::ACRO, _) => FlightMode::Acro,
        (m::OFFBOARD, _) => FlightMode::Offboard,
        (m::STABILIZED, _) => FlightMode::Stabilized,
        (m::TERMINATION, _) => FlightMode::Termination,
        (m::AUTO, s::TAKEOFF) => FlightMode::Takeoff,
        (m::AUTO, s::LOITER) => FlightMode::Hold,
        (m::AUTO, s::MISSION) => FlightMode::Mission,
        (m::AUTO, s::RTL) => FlightMode::Return,
        (m::AUTO, s::LAND) | (m::AUTO, s::PRECLAND) => FlightMode::Land,
        (m::AUTO, s::READY) => FlightMode::Ready,
        _ => FlightMode::Unknown,
    }
}

/// The (main, sub) pair used to command a mode with MAV_CMD_DO_SET_MODE. `None` for modes that
/// cannot be commanded from the GCS (unknown, termination, ready).
pub fn encode(mode: FlightMode) -> Option<(u8, u8)> {
    use auto_sub_mode as s;
    use main_mode as m;
    Some(match mode {
        FlightMode::Manual => (m::MANUAL, 0),
        FlightMode::Altitude => (m::ALTCTL, 0),
        FlightMode::Position => (m::POSCTL, 0),
        FlightMode::Acro => (m::ACRO, 0),
        FlightMode::Offboard => (m::OFFBOARD, 0),
        FlightMode::Stabilized => (m::STABILIZED, 0),
        FlightMode::Takeoff => (m::AUTO, s::TAKEOFF),
        FlightMode::Hold => (m::AUTO, s::LOITER),
        FlightMode::Mission => (m::AUTO, s::MISSION),
        FlightMode::Return => (m::AUTO, s::RTL),
        FlightMode::Land => (m::AUTO, s::LAND),
        FlightMode::Ready | FlightMode::Termination | FlightMode::Unknown => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_commandable_mode_round_trips() {
        for mode in [
            FlightMode::Manual,
            FlightMode::Altitude,
            FlightMode::Position,
            FlightMode::Acro,
            FlightMode::Offboard,
            FlightMode::Stabilized,
            FlightMode::Takeoff,
            FlightMode::Hold,
            FlightMode::Mission,
            FlightMode::Return,
            FlightMode::Land,
        ] {
            let (main, sub) = encode(mode).unwrap();
            assert_eq!(decode(pack(main, sub)), mode, "{mode:?}");
        }
    }

    #[test]
    fn known_px4_values() {
        // AUTO.LOITER as seen from PX4 SITL: main 4, sub 3.
        assert_eq!(decode(0x0304_0000), FlightMode::Hold);
        assert_eq!(decode(0x0003_0000), FlightMode::Position);
        assert_eq!(decode(0), FlightMode::Unknown);
        assert_eq!(decode(pack(main_mode::AUTO, 77)), FlightMode::Unknown);
    }
}
