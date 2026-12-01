# Phase 4 gate: verification status

This is plan section 17, "Phase 4: Multi-operator". Round 1 covers authority handover, the
payload station, station profiles and remote viewers. Round 2 covers encrypted station
connections (TLS). Round 3 covers the operations server and station sync. Video comes later. **Open** items are not done. "px4sim" means the evidence comes from the
simulator, not from PX4 SITL (see ADR 0006).

| Item | Status | Evidence |
|---|---|---|
| Command authority can be requested, offered, accepted and declined, including in flight (MO-02) | done (px4sim) | `core/commands/src/authority.rs` unit tests and the property test (random sequences of claim, release, take-over, request, offer, accept, decline and expiry never leave two holders, and a transfer only ever completes to the station it names). The e2e test `request_and_handover_in_flight` flies the simulator to 10 m. Pilot 2 requests, pilot 1 is told and accepts in the air, then pilot 1's commands are refused and pilot 2's are accepted. The same test offers command back by station name, declines a request, and checks that every step is audited and the hash chain verifies. |
| Separate camera and gimbal authority, with payload commands (payload station) | done (px4sim) | The e2e test `camera_authority_gimbal_photos_and_points` covers these steps. Pilots cannot take the camera. Payload commands need camera authority. Camera authority leaves flight authority untouched. The test points the gimbal to −30°/45° and reads the angles back from GIMBAL_DEVICE_ATTITUDE_STATUS, then takes a photo and starts recording, confirmed by CAMERA_IMAGE_CAPTURED and CAMERA_CAPTURE_STATUS. A commander then takes the camera, the operator is told, and their next command is refused. |
| Points of interest shared by every station | done | Same test: the payload operator marks a point, the pilot station sees it in its next snapshot, an observer is refused, removal works, and `poi` and `poi_removed` are audited. In the browser, Mark point, then a map click and a name, shows the point on the map at every station. |
| Station layouts: pilot, payload, commander, viewer (MO-01) | done | The client picks its layout at sign-in. `profile.test.ts` covers the role fallback: without the role the layout needs, the station shows the read-only viewer layout and says why. A layout is never a permission: the core still checks every request by role and authority. Checked in the browser with the demo accounts. |
| Remote viewers on slow links get fewer updates (MO-03) | done | The e2e test `remote_viewers_get_fewer_updates` checks that a 2 Hz viewer receives 4–8 snapshots in 3 s while a full-rate station receives 20 or more. The viewer layout asks for 2 Hz. |
| Encrypted transport between stations and the core (SE-04) | done | `core/api/tests/tls.rs` covers four cases. A station that trusts the station certificate signs in over WSS and receives snapshots. A plaintext WebSocket is not served. A station trusting a different certificate is refused. A bad certificate, or a network `listen` without TLS, stops the core at start. Unit tests cover the listen rule (127.0.0.1, ::1 and localhost are local; 0.0.0.0, LAN addresses and host names are not) and that a mismatched key is refused. Checked by hand with the real binary: `tls self-signed` refuses to overwrite a certificate. curl with the certificate gets 200 over HTTP/1.1, while curl without it, and plain HTTP, both fail. The fingerprint openssl sees matches the one the core logs. |
| Operations server with PostgreSQL and station sync | done (server and sync); **web pages and Docker Compose open** | `server/tests/sync.rs` runs against a real PostgreSQL 17.7 started for each test (ADR 0007) and covers three areas. **Delivery:** a station's real record store, audit log and sync agent deliver a closed record with its batteries, its flight log (byte for byte) and 3 audit entries. The fleet totals (1 flight, 0.5 h, battery cycle 1) are right. A retry delivers nothing new; a new audit entry and a late FlightLens verdict follow. **Refusals:** wrong keys and another station's key under this station's name; a station writing another station's record or log; a changed closed record (the server keeps the original); a damaged log (SHA-256); a second, different log; edited, gapped and rewritten audit entries. A retried audit batch is accepted, and replacing a key locks the old one out. **Offline:** with the server down nothing is lost, and the operator sees how many records wait and why. The next pass after the server starts catches up. `core/api/tests/ops_server.rs` runs a core whose own audit log (start, sign-in, refused command) reaches the server, with progress in the snapshot; a non-local `http://` server stops the core at start. `records.test.ts` covers the status line in the Records tab. |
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
- **TLS.**
  - `tls: {cert, key}` in the station config turns on HTTPS and WSS. The browser client already switches to `wss://` on an HTTPS page.
  - Without it, the core only accepts `listen` on localhost, so passwords, session tokens and commands never cross a network in the clear.
  - rustls with the ring provider: TLS 1.2 and 1.3, ALPN `http/1.1` for the WebSocket upgrade.
  - Each handshake runs in its own task with a 10 s limit, so a slow or plaintext client cannot hold up others.
  - `skywin-core tls self-signed --name <host> --name <ip>` writes `config/tls/cert.pem` and `key.pem` (ignored by git) and prints the SHA-256 fingerprint. `skywin-core tls fingerprint` prints it again later. The core also logs it at start.
- **Operations server** (`server/`, `skywin-server`; see ADR 0007).
  - **Delivery:** the core's sync agent sends the audit log first, then each closed record's body, its FlightLens analysis whenever that changes, and its flight log. It retries with backoff (5 s doubling to 5 min).
  - **Refusals:** a refused item (409/403/422) waits the longest backoff and is shown to the operator, because it needs a person.
  - **Status:** the Records tab says where delivery stands. "Up to date" only shows when the server confirmed the audit position and nothing waits.
  - **Server API (stations):** `GET/POST /api/sync/audit`, `PUT /api/sync/records/{id}`, `PUT /api/sync/records/{id}/analysis` and `PUT /api/sync/records/{id}/log`, with the station's name and sync key.
  - **Server API (operations centre):** `POST /api/login`, then `GET /api/stations`, `/api/records`, `/api/records/{id}`, `/api/records/{id}/log`, `/api/audit/{station}` and `/api/fleet`.
  - **Tools:** `skywin-server stations add|list`, `users add|list`, `tls self-signed`. Example config: `config/server.example.yaml`.
- **Snapshot rate.** The client sends `max_rate_hz` at login (clamped to 0.5–10 Hz). The core then skips snapshots that would arrive sooner. Alerts and replies are never skipped.

## Known limits

- **Trust is per station laptop.** A self-signed certificate has to be trusted on each station by hand, by importing `cert.pem` or comparing the fingerprint. A certificate from the operator's own CA works the same way; put the chain in `cert`.
- **The operations server has an API but no web pages yet.** The fleet, maintenance and observer pages, the FlightLens bridge on the server, and maintenance events are still open. Stations still post logs to FlightLens themselves.
- **No Docker Compose deployment yet.** The plan deploys the server with Docker Compose on Linux. This PC has no Docker, so the server was run and tested as a plain process against a portable PostgreSQL.
- **Database tests need PostgreSQL.** Without `tools/pgsql` or `SKYWIN_PG_BIN` they print `SKIPPED` and pass. CI must provide PostgreSQL for them to count.
- **The FlightLens upload is still plain HTTP.** It goes to `127.0.0.1:3001` on the same machine. If FlightLens moves to another host, `core/sync` needs TLS too (reqwest with rustls).

- **Gimbal and camera tested only against px4sim.** The simulator implements the gimbal manager and camera protocol in its simplest form. Real cameras differ (for example, MAVLink camera v2 versus trigger-only), so this needs checking against the real payload.
- **Points of interest are not saved across restarts.** They live in memory, and while a record is open they are also written into it. A core restart clears the map.
- **Station names are typed by hand.** The core does not publish a list of connected stations, so "Hand over…" takes a station name. An offer to a name no station uses is not rejected; it expires unanswered after 60 s, and the holder keeps command the whole time.
