# Phase 5 gate: verification status

This is plan section 17, "Phase 5: ISR video". Round 1 covers the parts that need no video
stack: KLV decoding, camera geometry, the footprint and click-to-geolocate with an accuracy
estimate (`core/video`, crate `skywin-video`). Round 2 covers video ingest and recording in
pure Rust, with no video runtime on the laptops (ADR 0005). Round 3 wires video into the core
and the simulator: video status, footprint and frame centre in every snapshot,
click-to-geolocate, and recording into the mission record. Live streaming to the stations
(WebRTC) and the payload station's video panel come next. **Open** items are not done.

| Item | Status | Evidence |
|---|---|---|
| KLV decoded correctly on MISB sample streams and the real payload (VI-01) | decoder done; **MISB samples and real payload open** | `core/video/src/klv.rs` decodes the MISB ST 0601 UAS Datalink Local Set: key, BER lengths, BER-OID tags and the 16-bit checksum. It reads the tags used for the footprint, geolocation and readout (time stamp, mission and platform names, platform heading, pitch and roll in short and full range, sensor position, fields of view, sensor relative angles, slant range, frame centre, corners as offsets or full coordinates, version). Unit tests cover: integer-to-value mappings, worked by hand from the standard's formulas; out-of-range markers decoded as unknown, not 0; checksum, key, truncation and missing-checksum errors; unknown, multi-byte and malformed tags skipped without losing the rest; offset corners added to the frame centre; long-form lengths and back-to-back packets; and an encoder round trip. Not yet checked against real MISB sample streams or the payload. |
| Footprint and click-to-geolocate within the shown accuracy in 95% of tests (VI-02, VI-03) | geometry done; **terrain data and real-payload tests open** | `core/video/src/geo.rs`: rays through the image, cast through WGS84 Earth-centred coordinates (curvature included) onto a terrain model (level ground, or a height grid with bilinear interpolation and voids). Tests: straight down and 45° oblique rays land where trigonometry says; the image's right and bottom edges map the right way; the footprint is a trapezoid; corners above the horizon are dropped; near-horizon rays and the sky are refused; unknown terrain gives no point; a hill shortens the ray. **Accuracy:** a Monte Carlo test runs 2,000 random poses and image points, with random errors of the stated size in camera position, height, pointing and terrain height. The true point lies inside the shown 95% radius in 97.5% of trials. No terrain data is installed yet (NF-05), and the stated errors are assumptions until measured on the payload. |
| Pose from KLV, or from telemetry without KLV | done | `core/video/src/pose.rs`. KLV and telemetry describing the same geometry give the same ground point; the telemetry pose reports a larger accuracy radius. Relative sensor angles follow the aircraft's heading and roll. Missing or stale inputs give no pose, never a pose filled with 0. KLV corner coordinates are used as given. |
| Video ingest: MPEG-TS over UDP, H.264 and KLV with time stamps (ADR 0005) | done (library); **not yet wired into the core** | `core/video/src/ts.rs` finds the streams through the PAT and PMT (CRC-checked) and reassembles PES packets. It reads H.264, and KLV in both forms: synchronous (stream type 0x15, metadata cells) and asynchronous (0x06 with "KLVA"). Unit tests use the muxer in `tsmux.rs`. Every frame and KLV packet comes back byte for byte, in both forms, fed in odd chunk sizes. A lost packet drops only its own frame. Garbage, including a stray sync byte, is skipped without losing the following packets. **Against ffmpeg 9** (`core/video/tests/ffmpeg.rs`): real H.264 from ffmpeg, muxed with our KLV, is decoded by ffprobe (all 50 frames, all 50 KLV packets, both forms). The same stream remuxed by ffmpeg's own MPEG-TS muxer is read by our demuxer: all frames, 25 fps time stamps, and every KLV packet decoded with its values. Tests that need ffmpeg print SKIPPED without it. |
| Recording: the stream as received, plus a metadata index | done (library) | `core/video/tests/ingest.rs` sends a stream over UDP as a payload would. The recording matches the sent bytes exactly (no re-encoding). The index has a line for every KLV packet (presentation time, arrival time and decoded values) and clock lines tying video time to UTC. Subscribers receive frames, with key frames marked, and decoded KLV. The status counts frames, KLV packets and errors. |
| Video in the core: status, footprint, frame centre, click-to-geolocate (VI-02, VI-03) | done (px4sim) | `core/api/tests/video.rs`: the simulator's payload sends MPEG-TS at 25 fps with KLV built from the simulated aircraft and stabilised gimbal (relative angles computed by taking the airframe attitude back out). The snapshot shows the link fresh, H.264, KLV present and the pose from KLV. At 30 m with the camera 60° down, the frame centre lies height / tan 60° out from the aircraft, within 1.5 m, with an accuracy radius of 2 to 30 m and all four footprint corners on the ground. A geolocate request for the frame centre agrees with the snapshot; the top of the frame is farther out; points outside the frame and aircraft without video are refused; observers may geolocate (read-only). When the payload stops sending KLV, the pose falls back to telemetry: the centre stays within 2 m, the radius grows and the KLV readout disappears. With the camera at the horizon there is no centre, and geolocation answers `near_horizon`. |
| Recording into the mission record | done (px4sim) | Same test. Starting the procedure starts the recording (`data/records/<record>-video.ts` and `.index.jsonl`); closing the record stops it first, so the record notes both the start and the file with its size. The file is whole transport packets, with a KLV index line per frame. Writing the test found that the record closed before the video stopped, which dropped the "video recorded" event; the video now stops first. |
| Recording with bookmarks imports into FlightLens replay with no manual sync (VI-04) | **open** | The index carries the time link; bookmarks and the export package come next. |
| Surveillance display complete (MD-03) | **open** | Needs the video panel on the payload station. |

## How it works

- **Camera frame.** x along the boresight, y to the image right, z to the image bottom.
  An image point is given as fractions of the frame (0..1 from the left and top), so it does
  not depend on the video resolution.
- **Orientation.**
  - **KLV:** platform heading, pitch and roll, then the sensor's relative azimuth, elevation
    and roll.
  - **Telemetry:** the gimbal is taken as stabilised. Its pitch is from the horizon and its
    yaw from the aircraft nose, as `GimbalState` reports them.
- **Accuracy radius.** Each input is moved by one standard deviation: pointing in two axes,
  and camera height combined with the terrain's height error. The horizontal spread of the
  resulting ground points, plus the camera's horizontal error, gives a covariance. The
  radius is taken from its larger axis at 95% (chi-square, two degrees of freedom), so it is
  slightly conservative.
- **Assumed errors.**
  - KLV: 0.5° pointing, 5 m horizontal, 10 m vertical.
  - Telemetry: 2° pointing (gimbal, attitude and timing), with the same position errors.
  - Replace them with measured figures from the real payload.
- **Refusals.** No point is given for any of these:
  - a ray less than 2° below the horizon;
  - a ray that does not reach the ground within 30 km;
  - no terrain data along the ray;
  - an accuracy radius over 2 km.

## Known limitations

- **No terrain data is installed.** `geo::Grid` reads a height grid, but no elevation model
  is packaged for an operating area yet (NF-05). Level ground is an explicit operator choice,
  not a default.
- **The gimbal's yaw frame is assumed.** The core does not read the yaw-frame flags of
  GIMBAL_DEVICE_ATTITUDE_STATUS. It assumes yaw relative to the nose, which is what PX4's
  gimbal manager reports by default.
- **Camera roll about the boresight is not in the accuracy estimate.** It barely moves the
  frame centre, but moves points near the image edges.
- **Only H.264 over MPEG-TS/UDP.** H.265 is recognised and recorded, but cannot be shown live
  without transcoding (ADR 0005). RTSP sources are not supported yet.
- **One payload, one aircraft.** `video:` names the aircraft carrying the payload.
- **Recording runs for the whole procedure,** from its start to the record's close, not from
  the payload-check step as the plan describes. Starting earlier loses nothing.
- **No picture in the stations yet.** The snapshot carries the link status, footprint and
  centre, but the video itself reaches no station until WebRTC is in.
- **Tested with synthetic and ffmpeg streams only**, not the real payload.
