//! Time helpers. All recorded times are UTC milliseconds since the Unix epoch; the aircraft's
//! boot time is recorded alongside where it is known, so records line up with FlightLens.

use std::time::{SystemTime, UNIX_EPOCH};

/// UTC milliseconds since the Unix epoch.
pub fn utc_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// UTC microseconds since the Unix epoch (tlog timestamps).
pub fn utc_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}
