//! What an external tool (e.g. QGroundControl) may send to the aircraft through the core.
//!
//! Outside maintenance mode only read-only requests pass: parameters, mission and log
//! *downloads*, heartbeats and time sync. Anything that changes the aircraft (commands, mode
//! changes, parameter writes, mission uploads, FTP) is blocked, so a second GCS cannot fly
//! the aircraft behind the core's permission, authority and audit checks.

use skywin_proto::MavMessage;

#[allow(deprecated)] // PX4 and QGroundControl still use MISSION_REQUEST / REQUEST_DATA_STREAM
pub fn external_may_send(msg: Option<&MavMessage>, maintenance: bool) -> bool {
    if maintenance {
        return true;
    }
    matches!(
        msg,
        Some(
            MavMessage::HEARTBEAT(_)
                | MavMessage::TIMESYNC(_)
                | MavMessage::PARAM_REQUEST_LIST(_)
                | MavMessage::PARAM_REQUEST_READ(_)
                | MavMessage::MISSION_REQUEST_LIST(_)
                | MavMessage::MISSION_REQUEST_INT(_)
                | MavMessage::MISSION_REQUEST(_)
                | MavMessage::MISSION_ACK(_)
                | MavMessage::LOG_REQUEST_LIST(_)
                | MavMessage::LOG_REQUEST_DATA(_)
                | MavMessage::LOG_REQUEST_END(_)
                | MavMessage::REQUEST_DATA_STREAM(_)
        )
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use skywin_proto::mavlink::dialects::common::*;

    #[test]
    fn commands_and_writes_are_blocked_unless_maintenance() {
        let cmd = MavMessage::COMMAND_LONG(COMMAND_LONG_DATA::default());
        let set = MavMessage::PARAM_SET(PARAM_SET_DATA::default());
        let upload = MavMessage::MISSION_COUNT(MISSION_COUNT_DATA::default());
        for m in [&cmd, &set, &upload] {
            assert!(!external_may_send(Some(m), false));
            assert!(external_may_send(Some(m), true));
        }
        assert!(!external_may_send(None, false), "unknown messages are blocked");
    }

    #[test]
    fn read_only_requests_pass() {
        let m = MavMessage::PARAM_REQUEST_LIST(PARAM_REQUEST_LIST_DATA::default());
        assert!(external_may_send(Some(&m), false));
    }
}
