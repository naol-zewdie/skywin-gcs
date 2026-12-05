//! The camera pose for the footprint and geolocation: from KLV when the payload sends it, or
//! else from MAVLink telemetry (aircraft position and attitude plus gimbal angles), marked as
//! less accurate (plan section 9, pipeline step 4).

use crate::geo::{mul, rotation, Camera, Footprint, Lla, Uncertainty};
use crate::klv::Klv;
use serde::Serialize;
use skywin_proto::api::{AircraftState, GimbalYawFrame};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PoseSource {
    /// MISB ST 0601 metadata from the payload, per frame.
    Klv,
    /// Aircraft telemetry and gimbal angles: lower accuracy, and not matched per frame.
    Telemetry,
}

/// Errors assumed for KLV poses: payloads with an INS report their pointing to well under a
/// degree. Replace with the payload's figures once measured (phase 5 acceptance on the real
/// payload).
pub const KLV_SIGMA: Uncertainty = Uncertainty { angle_deg: 0.5, horizontal_m: 5.0, vertical_m: 10.0 };
/// Errors assumed for telemetry poses: gimbal encoder and attitude errors, plus the time
/// between the telemetry sample and the video frame.
pub const TELEMETRY_SIGMA: Uncertainty = Uncertainty { angle_deg: 2.0, horizontal_m: 5.0, vertical_m: 10.0 };

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Pose {
    pub camera: Camera,
    pub source: PoseSource,
}

/// Camera fields of view, from the payload configuration, used when KLV does not give them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Optics {
    pub hfov_deg: f64,
    pub vfov_deg: f64,
}

impl Pose {
    /// The pose in a KLV packet. Needs the sensor position, platform heading, pitch and roll,
    /// sensor relative azimuth and elevation, and both fields of view (from `optics` when the
    /// packet lacks them). Relative roll counts as 0 when absent. `None` when anything else
    /// is missing: an unknown is never filled with 0.
    pub fn from_klv(k: &Klv, optics: Option<Optics>) -> Option<Self> {
        let pos = Lla { lat: k.sensor_lat?, lon: k.sensor_lon?, alt_m: k.sensor_alt_m? };
        let body = rotation(k.platform_heading_deg?, k.platform_pitch_deg?, k.platform_roll_deg?);
        let gimbal = rotation(k.sensor_rel_azimuth_deg?, k.sensor_rel_elevation_deg?, k.sensor_rel_roll_deg.unwrap_or(0.0));
        let hfov_deg = k.hfov_deg.or(optics.map(|o| o.hfov_deg))?;
        let vfov_deg = k.vfov_deg.or(optics.map(|o| o.vfov_deg))?;
        if !(0.1..179.0).contains(&hfov_deg) || !(0.1..179.0).contains(&vfov_deg) {
            return None;
        }
        Some(Self { camera: Camera { pos, to_ned: mul(&body, &gimbal), hfov_deg, vfov_deg, sigma: KLV_SIGMA }, source: PoseSource::Klv })
    }

    /// The pose from telemetry. The gimbal is taken as stabilised: its pitch is measured from
    /// the horizon, and its yaw from the aircraft nose or from north, as its flags say
    /// (`GimbalState::yaw_frame`). `None` when position, attitude, gimbal angles or the yaw
    /// frame are missing or stale.
    pub fn from_telemetry(a: &AircraftState, optics: Optics) -> Option<Self> {
        let g = a.gimbal.as_ref()?;
        if a.position.stale || a.attitude.stale || g.freshness.stale || a.position.age_ms.is_none() || g.freshness.age_ms.is_none() {
            return None;
        }
        let pos = Lla { lat: a.lat?, lon: a.lon?, alt_m: a.alt_amsl_m? as f64 };
        let azimuth = match g.yaw_frame? {
            GimbalYawFrame::Vehicle => a.yaw_deg.or(a.heading_deg)? as f64 + g.yaw_deg? as f64,
            GimbalYawFrame::Earth => g.yaw_deg? as f64,
        };
        let to_ned = rotation(azimuth, g.pitch_deg? as f64, 0.0);
        Some(Self {
            camera: Camera { pos, to_ned, hfov_deg: optics.hfov_deg, vfov_deg: optics.vfov_deg, sigma: TELEMETRY_SIGMA },
            source: PoseSource::Telemetry,
        })
    }
}

/// The footprint KLV states directly (corner coordinates), when present: the plan draws those
/// as given instead of computing them.
pub fn klv_footprint(k: &Klv) -> Option<Footprint> {
    let c = k.corners?;
    Some(Footprint { corners: c.map(Some), center: None })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geo::Flat;
    use crate::klv;
    use skywin_proto::api::{Freshness, GimbalState};

    const FRESH: Freshness = Freshness { age_ms: Some(100), stale: false };
    const OPTICS: Optics = Optics { hfov_deg: 40.0, vfov_deg: 30.0 };

    fn klv_packet() -> Klv {
        Klv {
            sensor_lat: Some(8.98),
            sensor_lon: Some(38.75),
            sensor_alt_m: Some(2500.0),
            platform_heading_deg: Some(90.0),
            platform_pitch_deg: Some(0.0),
            platform_roll_deg: Some(0.0),
            sensor_rel_azimuth_deg: Some(0.0),
            sensor_rel_elevation_deg: Some(-45.0),
            hfov_deg: Some(40.0),
            vfov_deg: Some(30.0),
            ..Default::default()
        }
    }

    fn aircraft() -> AircraftState {
        AircraftState {
            position: FRESH,
            attitude: FRESH,
            lat: Some(8.98),
            lon: Some(38.75),
            alt_amsl_m: Some(2500.0),
            yaw_deg: Some(90.0),
            gimbal: Some(GimbalState {
                pitch_deg: Some(-45.0),
                yaw_deg: Some(0.0),
                yaw_frame: Some(GimbalYawFrame::Vehicle),
                freshness: FRESH,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn klv_and_telemetry_agree_on_the_same_geometry() {
        let g = Flat { elevation_m: 2000.0, sigma_m: 0.0 };
        // Through the encoder and decoder, as it would arrive.
        let (k, _) = klv::decode(&klv::encode(&klv_packet())).unwrap();
        let a = Pose::from_klv(&k, None).unwrap().camera.geolocate(0.5, 0.5, &g).unwrap();
        let b = Pose::from_telemetry(&aircraft(), OPTICS).unwrap().camera.geolocate(0.5, 0.5, &g).unwrap();
        assert!((a.lat - b.lat).abs() < 1e-6 && (a.lon - b.lon).abs() < 1e-6, "{a:?} {b:?}");
        // Facing east, 45° down, 500 m up: 500 m east of the aircraft.
        assert!((a.slant_range_m - 707.1).abs() < 0.5);
        assert!(b.accuracy_m > 2.0 * a.accuracy_m, "telemetry is less accurate: {} vs {}", b.accuracy_m, a.accuracy_m);
    }

    #[test]
    fn klv_relative_angles_follow_the_aircraft() {
        let g = Flat { elevation_m: 2000.0, sigma_m: 0.0 };
        // Camera 90° right of the nose on an aircraft heading east: it looks south.
        let k = Klv { sensor_rel_azimuth_deg: Some(90.0), ..klv_packet() };
        let p = Pose::from_klv(&k, None).unwrap().camera.intersect(0.5, 0.5, &g).unwrap();
        assert!(p.lat < 8.98 - 0.004 && (p.lon - 38.75).abs() < 1e-5, "{p:?}");
        // A 10° roll to the right with the camera looking straight right tilts it down further.
        let level = Pose::from_klv(&k, None).unwrap().camera.intersect(0.5, 0.5, &g).unwrap();
        let rolled = Pose::from_klv(&Klv { platform_roll_deg: Some(10.0), ..k }, None).unwrap().camera.intersect(0.5, 0.5, &g).unwrap();
        assert!(rolled.slant_range_m < level.slant_range_m);
    }

    #[test]
    fn missing_or_stale_inputs_give_no_pose() {
        assert!(Pose::from_klv(&Klv { platform_roll_deg: None, ..klv_packet() }, None).is_none());
        assert!(Pose::from_klv(&Klv { hfov_deg: None, ..klv_packet() }, None).is_none());
        assert!(Pose::from_klv(&Klv { hfov_deg: None, ..klv_packet() }, Some(OPTICS)).is_some(), "fields of view from the payload config");
        let mut a = aircraft();
        a.attitude.stale = true;
        assert!(Pose::from_telemetry(&a, OPTICS).is_none());
        let mut a = aircraft();
        a.gimbal.as_mut().unwrap().pitch_deg = None;
        assert!(Pose::from_telemetry(&a, OPTICS).is_none());
        let mut a = aircraft();
        a.gimbal.as_mut().unwrap().freshness = Freshness { age_ms: None, stale: false };
        assert!(Pose::from_telemetry(&a, OPTICS).is_none(), "never received");
    }

    #[test]
    fn gimbal_yaw_in_earth_frame_ignores_the_heading() {
        let g = Flat { elevation_m: 2000.0, sigma_m: 0.0 };
        // Vehicle frame: 0° from the nose of an aircraft heading east looks east.
        let east = Pose::from_telemetry(&aircraft(), OPTICS).unwrap().camera.intersect(0.5, 0.5, &g).unwrap();
        assert!(east.lon > 38.75 + 0.004 && (east.lat - 8.98).abs() < 1e-5, "{east:?}");
        // Earth frame: 0° is north whatever the heading.
        let mut a = aircraft();
        a.gimbal.as_mut().unwrap().yaw_frame = Some(GimbalYawFrame::Earth);
        let north = Pose::from_telemetry(&a, OPTICS).unwrap().camera.intersect(0.5, 0.5, &g).unwrap();
        assert!(north.lat > 8.98 + 0.004 && (north.lon - 38.75).abs() < 1e-5, "{north:?}");
        // The earth-frame pose does not need the aircraft heading.
        a.yaw_deg = None;
        a.heading_deg = None;
        assert!(Pose::from_telemetry(&a, OPTICS).is_some());
        // Contradicting flags: no pose rather than a guess.
        a.gimbal.as_mut().unwrap().yaw_frame = None;
        assert!(Pose::from_telemetry(&a, OPTICS).is_none());
    }

    #[test]
    fn klv_corners_are_used_as_given() {
        let c = [(8.98, 38.75), (8.98, 38.76), (8.97, 38.76), (8.97, 38.75)];
        let f = klv_footprint(&Klv { corners: Some(c), ..Default::default() }).unwrap();
        assert_eq!(f.corners, c.map(Some));
        assert!(klv_footprint(&Klv::default()).is_none());
    }
}
