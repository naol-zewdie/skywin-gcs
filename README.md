# Skywin GCS

An operations ground control station for Skywin's PX4 aircraft. A **core service** owns the
aircraft links and enforces every safety rule. Pilot, payload, commander and browser stations
are clients of the core. QGroundControl remains the tool for setup and calibration.

This repository holds **phases 0–3** of the build plan (the single-operator MVP plus the data
platform), **phase 4** (multi-operator and server) and the first five rounds of **phase 5**
(ISR video). It contains:
- the core service;
- the pilot station;
- mission templates with upload and read-back;
- guided procedures with launch gates;
- mission records;
- what happens next on a failsafe, from PX4's own parameters;
- survey progress;
- automatic FlightLens analysis of every flight;
- fleet and maintenance tracking;
- command handover between stations, a payload (camera) station, commander and viewer layouts;
- encrypted station connections (HTTPS/WSS);
- the operations server: records, flight logs and audit logs from every station, in PostgreSQL,
  with operations-centre pages for the fleet, records, stations and audit logs, and a FlightLens
  bridge for logs stations could not send themselves;
- KLV (MISB ST 0601) decoding, the camera footprint and click-to-geolocate with an accuracy
  estimate;
- video from the payload (MPEG-TS over UDP, H.264 and KLV), in Rust with no video runtime:
  recorded into each mission record, shown live on the payload and watch stations over WebRTC,
  with the camera footprint on the map, click-on-the-picture geolocation, bookmarks, and a
  replay export package tying the video to the flight log for FlightLens;
- MAVLink 2 message signing with one key per aircraft: keys made, rotated and loaded by an
  admin, stored encrypted, every outgoing frame signed and every incoming one checked;
- signed release packages, installed by an admin with the station stopped, with rollback;
- the stations in English or Amharic, with metric or aviation units, chosen per station;
- the simulation and link-fault tools.

Verification status, including what is still open:
- [Phase 1](docs/phase-1-verification.md)
- [Phase 2](docs/phase-2-verification.md)
- [Phase 3](docs/phase-3-verification.md)
- [Phase 4](docs/phase-4-verification.md)
- [Phase 5](docs/phase-5-verification.md)
- [Phase 6](docs/phase-6-verification.md)

For operators: [operator manual](docs/operator-manual.md). For station admins: [runbook](docs/runbook.md).

```
core/        Rust workspace (one crate per module, plan section 12)
  proto/       client API schema (generates TypeScript types), MAVLink codec, PX4 modes
  links/       UDP/TCP/serial links, loss/RTT/RSSI stats, primary/backup failover, router
  vehicle/     one source of truth per aircraft, with the age of every value
  commands/    permission matrix, command authority, confirmation tiers, COMMAND_ACK, audit
  missions/    templates, mission generation and validation, MAVLink upload + read-back
  procedures/  YAML procedures, check expressions, overrides, launch gates
  records/     mission records in SQLite, FlightLens sync queue, fleet and maintenance
  whatnext/    failsafe outcomes from PX4 parameters through a versioned mapping
  sync/        sync agents: flight logs to FlightLens; records, logs, audit to the ops server
  tls/         TLS for the core and the server: certificates, listener, client trust
  alerts/      four alert levels, de-duplication, acknowledgement
  recorder/    hash-chained audit log, per-session tlog + events
  auth/        accounts (Argon2id), station-bound sessions
  api/         skywin-core binary: config, runtime, WebSocket API, CLI
server/      skywin-server: operations server (PostgreSQL), station sync API, fleet
clients/     npm workspace: shared/ (tokens, API client, map, HUD, alerts), pilot/ (stations), ops/ (operations centre)
sim/         px4sim (simulated PX4 quad) and linkfault (loss/latency/drop proxy)
config/      station.yaml, server.example.yaml, tiers.yaml, templates/, procedures/, px4-params/, maintenance.yaml
docs/        ADRs and verification status
```

## Run the simulation demo (Windows)

You need:
- Rust, GNU toolchain: `rustup default stable-x86_64-pc-windows-gnu`;
- WinLibs MinGW-w64: `winget install BrechtSanders.WinLibs.POSIX.UCRT`;
- Node 20 or newer.

```powershell
powershell -ExecutionPolicy Bypass -File scripts\demo.ps1
```

Open http://127.0.0.1:8710 and sign in as `lead` with the password `skywin-demo`. `lead`
holds the pilot, payload and commander roles, so one person can run a whole flight. The demo
also creates separate `pilot`, `payload`, `commander` and `observer` accounts, for simulation
only.

Then try a full mission:
1. On **Fly**, take command.
2. On **Plan**, choose Area survey, click four corners on the map, then press Plan and check.
3. Press Start checklist with this mission. On **Checklist**, work through the phases: tick the
   manual steps, enter the wind, upload and verify, then sign off.
4. Arm and start the mission from **Fly**. Arming is refused until the launch phase passes.
5. After landing, finish post-flight and close the record. Open it under **Records**.

Use a second browser window as `commander` to try a take-over (tier 3).

To try the payload's video, start the demo with `-Video` (ffmpeg makes a test-pattern clip the
first time; set `SKYWIN_FFMPEG_DIR` if it is not on PATH):

```powershell
powershell -ExecutionPolicy Bypass -File scripts\demo.ps1 -Video
```

Choose the Payload layout. The video is docked over the map. Fly the aircraft up and point the
camera down: the map shows the camera footprint and frame centre. Click the picture to find that
point on the ground, with its accuracy, and press Mark to keep it as a point of interest. Start
the checklist to record; press **B** to bookmark a moment. Closing the record writes the export
package next to the video in `data/records/`.

To try an offline map, start the demo with `-Maps`. It builds a synthetic map of the
simulator's area (made-up imagery and a hill about 1.2 km north-east of home, signed with a
demo-only key) and installs it. On **Plan**, a corridor from home over the hill at 40 m fails
Terrain clearance, and the same corridor going north instead passes. Never use the demo map for
flying.

```powershell
powershell -ExecutionPolicy Bypass -File scripts\demo.ps1 -Maps
```

## Stations on other machines (TLS)

The core listens on 127.0.0.1 only, unless the station config has a TLS certificate (SE-04):

```
.\target\debug\skywin-core.exe tls self-signed --name field-station-1.local --name 192.168.1.10
```

Then set `listen: 0.0.0.0:8710` and uncomment `tls:` in `config/station.yaml`. Trust
`config/tls/cert.pem` on each station laptop, and check the fingerprint the core logs at start
against the one the browser shows. Stations then open `https://<host>:8710`.

## Operations server

`skywin-server` keeps copies of every station's closed records, flight logs and audit log in
PostgreSQL. Stations push to it whenever they can reach it; they fly without it.

```
copy config\server.example.yaml config\server.yaml      # then set database_url
.\target\debug\skywin-server.exe tls self-signed --name ops.skywin.local --name 10.0.0.5
.\target\debug\skywin-server.exe stations add field-station-1   # prints the sync key once
.\target\debug\skywin-server.exe serve
```

On the station, save the key to `config/ops.key`, copy the server's `cert.pem` to
`config/ops-server.pem`, and uncomment `ops_server:` in `config/station.yaml`. The Records tab
shows whether everything has reached the server.

The server also serves the operations-centre pages (`web_dir: clients/ops/dist`; build them with
`npm --prefix clients run build`). They show the following, read-only:
- the fleet, with the same maintenance rules as the stations (`maintenance_file`);
- every station's records and flight logs;
- which stations run outdated software;
- each station's audit log.

With `flightlens: {url: …}` in the server config, the server sends every flight log a station
could not send to FlightLens, and the station gets the verdict back on its next sync.

To try it with demo data:

```powershell
.\scripts\ops-demo.ps1
```

This starts a throwaway PostgreSQL from `tools/pgsql` and the server on http://127.0.0.1:8720
(sign in as `ops` / `skywin-demo`). It also has three demo stations deliver flights,
FlightLens verdicts and maintenance through the real sync agent. If FlightLens runs on :3001, the
flights still waiting for a verdict carry a real simulation tlog and go through the bridge.

On a Linux host, `deploy/compose.yaml` runs the server, PostgreSQL and FlightLens together; see
[docs/deploy.md](docs/deploy.md).

Tests that need PostgreSQL use the portable EnterpriseDB build unpacked into `tools/pgsql`
(git-ignored), or the binaries in `SKYWIN_PG_BIN`.

## Run against PX4 SITL or a real radio

Edit `config/station.yaml`:
- PX4 SITL sends to UDP 14550, which is already configured.
- For a radio, add a `serial` link.

Create real accounts:

```powershell
. .\scripts\env.ps1; cargo run -p skywin-core -- users add naol --name "Naol" --role pilot
```

Then serve:

```powershell
cargo run -p skywin-core -- serve
```

Check the audit chain at any time:

```powershell
cargo run -p skywin-core -- audit verify
```

## Releases and updates

Releases are built from a version tag by `.github/workflows/release.yml` (or locally with
`scripts/build-release.ps1 -Version X.Y.Z -Key release.key`): tests, changelog, test report,
then a package signed with the release key. Make the key once:

```powershell
cargo run -p skywin-release -- keygen --private release.key --public config\release-keys\ci.pub
```

Keep `release.key` secret (CI secret `SKYWIN_RELEASE_KEY`); copy the `.pub` file to every
station's `config\release-keys`. On the station, with every aircraft landed and the core
stopped:

```powershell
skywin-core update install D:\skywin-gcs-1.1.0 --by admin-name
skywin-core update status
skywin-core update rollback --by admin-name
```

Versions sit side by side under the install root (`versions\X.Y.Z`); the previous one is kept
for rollback. Run the station from `versions\<current>\files\bin\skywin-core.exe`, which
serves the station pages installed next to it.

Offline maps are packaged and installed the same way, per area: `skywin-maps build` signs a
package, and `skywin-core maps install|list|rollback` installs it (see the runbook).

## Develop

```powershell
. .\scripts\env.ps1
cargo test --workspace
```

```powershell
cargo clippy --workspace --all-targets
```

```powershell
npm --prefix clients run dev
```

```powershell
npm --prefix clients test
```

`npm run dev` serves the station on :5180 and proxies `/ws` to a core on :8710.
`npm --prefix clients run dev:ops` serves the operations pages on :5181 and proxies `/api` to a
server on :8720.

After changing `core/proto/src/api.rs`, run `cargo test -p skywin-proto` to regenerate
`clients/shared/src/schema/`.

## Safety rules the code follows

- PX4's failsafes are the safety net. The core sends a GCS heartbeat and never commands on its
  own. A client crash or reconnect never sends a command.
- Every command passes through `core/commands`. Each one goes through these checks, in order:
  1. permission;
  2. authority;
  3. state rules;
  4. confirmation tier;
  5. COMMAND_ACK with retries.

  Every attempt is audited, including refusals.
- Stale is shown as stale. Values keep their last reading, greyed and labelled with their age.
  Unknown values are "—", never 0.
