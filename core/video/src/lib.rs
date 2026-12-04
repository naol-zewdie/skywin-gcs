//! Video and ISR (plan section 9). This crate holds the parts that need no video stack:
//!
//! - [`klv`]: the MISB ST 0601 UAS Datalink Local Set carried next to the video (VI-01);
//! - [`geo`]: camera rays, the footprint on the ground and click-to-geolocate with an accuracy
//!   estimate (VI-02, VI-03), against a [`geo::Terrain`];
//! - [`hgt`]: offline elevation from SRTM-style `.hgt` height tiles (NF-05);
//! - [`pose`]: the camera pose, from KLV or, without KLV, from MAVLink telemetry.
//!
//! - [`ingest`]: MPEG-TS over UDP from the payload: status, live frames and KLV, recording;
//! - [`ts`] and [`tsmux`]: MPEG-TS demuxing (H.264 and KLV with time stamps) and a small muxer
//!   for the simulator and tests (ADR 0005: no video runtime on the laptops);
//! - [`webrtc`]: live video to browsers over WebRTC, passed through and adapted per viewer.
//!
//! Unknown stays unknown: a missing value, unknown terrain or a ray near the horizon gives no
//! point rather than a guessed one.

pub mod geo;
pub mod hgt;
pub mod ingest;
pub mod klv;
pub mod pose;
pub mod ts;
pub mod tsmux;
pub mod webrtc;
