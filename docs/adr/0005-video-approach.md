# ADR 0005: Video — GStreamer ingest and recording, WebRTC distribution (phase 4–5)

Status: proposed (2026-11-26)

## Decision (to confirm in phase 4)
- GStreamer ingests RTP/RTSP or MPEG-TS with H.264/H.265, demuxes KLV, and records the
  original stream without re-encoding.
- A selective forwarding unit sends the stream to stations and viewers over WebRTC.
- Metadata travels on the data channel and is matched to frames by timestamp.

## Open questions
- Is a GStreamer runtime acceptable on Windows field laptops?
- Does the payload provide KLV? If not, use the MAVLink gimbal fallback.
- Which hardware decoder do the field laptops have?
