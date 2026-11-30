# Phase 4 gate: verification status (round 1)

This is plan section 17, "Phase 4: Multi-operator". Round 1 covers authority handover, the
payload station, station profiles and remote viewers. TLS, the operations server and video
come in later rounds. **Open** items are not done. "px4sim" means the evidence comes from the
simulator, not from PX4 SITL (see ADR 0006).

| Item | Status | Evidence |
|---|---|---|
| Command authority can be requested, offered, accepted and declined, including in flight (MO-02) | done (px4sim) | `core/commands/src/authority.rs` unit tests and the property test (random sequences of claim, release, take-over, request, offer, accept, decline and expiry never leave two holders, and a transfer only ever completes to the station it names). The e2e test `request_and_handover_in_flight` flies the simulator to 10 m. Pilot 2 requests, pilot 1 is told and accepts in the air, then pilot 1's commands are refused and pilot 2's are accepted. The same test offers command back by station name, declines a request, and checks that every step is audited and the hash chain verifies. |
| Separate camera and gimbal authority, with payload commands (payload station) | done (px4sim) | The e2e test `camera_authority_gimbal_photos_and_points` covers these steps. Pilots cannot take the camera. Payload commands need camera authority. Camera authority leaves flight authority untouched. The test points the gimbal to −30°/45° and reads the angles back from GIMBAL_DEVICE_ATTITUDE_STATUS, then takes a photo and starts recording, confirmed by CAMERA_IMAGE_CAPTURED and CAMERA_CAPTURE_STATUS. A commander then takes the camera, the operator is told, and their next command is refused. |
| Points of interest shared by every station | done | Same test: the payload operator marks a point, the pilot station sees it in its next snapshot, an observer is refused, removal works, and `poi` and `poi_removed` are audited. In the browser, Mark point, then a map click and a name, shows the point on the map at every station. |
| Station layouts: pilot, payload, commander, viewer (MO-01) | done | The client picks its layout at sign-in. `profile.test.ts` covers the role fallback: without the role the layout needs, the station shows the read-only viewer layout and says why. A layout is never a permission: the core still checks every request by role and authority. Checked in the browser with the demo accounts. |
| Remote viewers on slow links get fewer updates (MO-03) | done | The e2e test `remote_viewers_get_fewer_updates` checks that a 2 Hz viewer receives 4–8 snapshots in 3 s while a full-rate station receives 20 or more. The viewer layout asks for 2 Hz. |
| Encrypted transport between stations and the core (SE-04) | **open** | Next round: TLS on the WebSocket and HTTP API, with the station certificate in `config/station.yaml`. |
| Operations server with PostgreSQL and station sync | **open** | Next round. Records stay in each field station's SQLite database for now. |
| Live video to the payload and viewer stations (WebRTC) | **open** | Depends on the Phase 5 video pipeline. The payload station shows gimbal angles, recording state and photo count, but no picture. |

## How it works

- **Handover.**
  - A transfer is one pending request or offer per aircraft. It lasts 60 s.
  - A **request** comes from another flying station and goes to the holder.
  - An **offer** comes from the holder and names a station.
  - Only the holder can accept a request, and only the named station can accept an offer.
  - Either side can decline; the side that started it can withdraw it.
  - Take-over, release and authority expiry clear any pending transfer.
  - Request, offer and accept are tier 2 (confirm), decline is tier 1.
  - Every step goes through the normal checks, in order: role, then state rules, then tier, then audit.
  - The other side always gets a notice.
- **Camera authority.**
  - It works like flight authority, but separately. Payload operators and commanders may hold it, and a commander's claim takes it over.
  - Payload commands go to the camera component (100) as MAVLink 2 camera and gimbal manager commands.
  - Gimbal angles are clamped to −90…30° pitch and ±180° yaw.
- **Snapshot rate.** The client sends `max_rate_hz` at login (clamped to 0.5–10 Hz). The core then skips snapshots that would arrive sooner. Alerts and replies are never skipped.

## Known limits

- **Gimbal and camera tested only against px4sim.** The simulator implements the gimbal manager and camera protocol in its simplest form. Real cameras differ (for example, MAVLink camera v2 versus trigger-only), so this needs checking against the real payload.
- **Points of interest are not saved across restarts.** They live in memory, and while a record is open they are also written into it. A core restart clears the map.
- **Station names are typed by hand.** The core does not publish a list of connected stations, so "Hand over…" takes a station name. An offer to a name no station uses is not rejected; it expires unanswered after 60 s, and the holder keeps command the whole time.
