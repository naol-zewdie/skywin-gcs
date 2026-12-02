# ADR 0005: Video — pure Rust ingest and recording, WebRTC pass-through (phase 5)

Status: accepted (2026-12-02). Replaces the GStreamer proposal of 2026-11-26.

## Decision
- **No video runtime on the field laptops.** The core receives and handles the video itself,
  in Rust (`core/video`), with no GStreamer or ffmpeg installation.
- **Ingest.** MPEG-TS over UDP from the payload (the common output of ISR payloads and video
  encoders). The core demuxes it itself: H.264 video, and KLV metadata (MISB ST 0601) in
  either the synchronous (stream type 0x15) or asynchronous (0x06, registration "KLVA") form.
- **Recording.** The stream is written to disk exactly as received (no re-encoding), next to a
  metadata index that ties each KLV packet's presentation time to UTC.
- **Distribution.** The H.264 video goes to stations and viewers over WebRTC without
  re-encoding. Browsers decode it, in hardware where the laptop has it. Metadata travels
  alongside, matched to frames by timestamp.
- **Without KLV.** The camera pose comes from MAVLink telemetry and is marked less accurate
  (`skywin_video::pose`).

## Why
- One less runtime to install, update and support on rugged Windows laptops in the field.
- No re-encoding keeps latency down (NF-03) and the recording faithful.
- The pieces involved (MPEG-TS, KLV, RTP for WebRTC) are small, well specified formats, so
  they can be tested against independent tools (ffmpeg and ffprobe in the tests).

## Consequences
- **The core cannot transcode.** H.265, or a source WebRTC cannot carry as it is, is recorded
  but not shown live. Supporting it later means adding ffmpeg or GStreamer as an optional
  converter, behind the same ingest interface.
- **RTSP sources** need an RTSP client in the core, or the payload set to send MPEG-TS over
  UDP. MPEG-TS over UDP comes first.
- **Tests need ffmpeg only as a reference.** Tests that need it are skipped when it is not
  installed, and say so.

## Open questions
- Does the real payload send KLV, and in which form? If not, use the MAVLink gimbal fallback.
- Does the real payload's encoder send H.264, at what profile, and how often does it send key
  frames (this bounds how long a new viewer waits for a picture)?
