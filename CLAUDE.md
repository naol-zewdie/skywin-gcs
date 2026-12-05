# Skywin GCS — conventions

## Safety rules (never break)
- Only `core/` talks MAVLink. Clients never send MAVLink and never bypass `core/commands`.
- Every command goes through the checks in `CommandService`: permission, authority, state rules,
  confirmation tier, ACK, audit. New commands get an entry in `config/tiers.yaml`.
  `force_disarm`, `flight_termination` and `take_over` stay at tier 3. The loader refuses to
  lower them.
- The core never commands on its own. A reconnect, a resumed session or a lapsed authority
  never sends anything to the aircraft.
- Unknown is `None` / `null` / "—", never 0. Stale values keep their last value but are marked
  stale, with their age.
- In-flight safety rules assume airborne when the landed state is unknown.
- Audit entries are append-only and hash-chained. Never rewrite `data/audit.jsonl`.
- Flight authority and camera (payload) authority are separate. Payload commands never move
  the aircraft and never need flight authority; flight commands never use camera authority.
- Clients reach the core over the network only with TLS. `Config::validate` refuses a non-local
  `listen` without `tls`; never weaken that check. Keys in `config/tls/` are never committed.
- The operations server only receives copies. It never talks to aircraft and never commands;
  stations must fly with it unreachable. Every sync upload stays idempotent. Closed records
  never change on the server, and audit entries are stored only if they continue the station's
  hash chain (`skywin_recorder::check_next`).
- Station profiles (pilot, payload, commander, viewer) are layouts, not permissions. The core
  checks every request by role and authority whatever layout sent it.
- Procedure checks treat a missing or stale value as unknown, never as a pass. Mission
  validation reports unknown (for example terrain) instead of guessing.
- Geolocation never guesses: no terrain data, a ray near the horizon or an accuracy radius too
  large gives no point. Every point shown carries its accuracy radius.
- Procedures and templates are data. Bump `version` when you change one; the version is stored
  in every mission record. Closed records never change.

## Frames and units
- Positions are WGS84 degrees. Altitudes are metres: `alt_amsl_m` above mean sea level,
  `alt_rel_m` above home.
- Velocities are NED in m/s. Angles in the API are degrees; MAVLink uses radians.
- PX4 takeoff `param7` is AMSL.
- Times are UTC milliseconds (`utc_ms`). The aircraft's `time_boot_ms` is recorded alongside.

## Code layout
- One crate per core module, as in plan section 12. The client API schema lives in
  `core/proto/src/api.rs`. The TypeScript types are generated: run `cargo test -p skywin-proto`.
  Never edit `clients/shared/src/schema/` by hand.
- Clients use only tokens from `clients/shared/src/tokens.css`.
- Operator-facing text the core writes (alerts, log, confirmations, what-next, replies and
  notices; use `Reply::ok/error/result` and `ServerMsg::notice`) is built with
  `Text::new("English {placeholder}")` (`core/proto/src/text.rs`), with names and figures as
  values. Run `cargo test -p skywin-proto` to export the templates, then add their Amharic to
  `clients/shared/src/i18n-am.ts`. Station strings are wrapped in `t()`/`tk()`; the catalogue
  test (`clients/pilot/src/i18n.test.ts`) fails on a missing entry or a lost placeholder.
  Operator text in procedures, templates and `maintenance.yaml` (`name`, `text`, `label`,
  `description`) is exported as `DATA_TEXTS` and translated by its English: wrap it in `t()`
  on the station, and keep the data files in English (a translation is not a version bump).
- Status never relies on colour alone: pair it with a shape and text.

## Offline maps
- Map packages are signed release packages with format `skywin-map` (`skywin_release::pack_as`,
  `verify_as`). They are installed only with the core stopped, as updates are. Never load an
  unverified map.
- Synthetic map data (`skywin_maps::synth`) is for tests and the demo only.

## Tests that need PostgreSQL
- `server::testing::TempPg` starts a throwaway cluster from `tools/pgsql/bin` (portable
  EnterpriseDB build, git-ignored) or `SKYWIN_PG_BIN`. Without one, those tests print `SKIPPED`.
- Never capture `pg_ctl start` output with pipes: the server inherits them and the call hangs.
- `scripts/ops-demo.ps1` runs the server with seeded demo stations (`server/examples/seed.rs`).
  Killing it (for example stopping a preview) leaves PostgreSQL running. The script reuses it,
  or stop it with `tools\pgsql\bin\pg_ctl.exe stop -D data-ops-demo\pg`.
- Fleet state has one implementation, `skywin_records::fleet::derive`, used by both the core
  and the server. Change it there, not in either caller.
- The ops pages import from `@skywin/shared/src/...` directly (not the index), so MapLibre stays
  out of their bundle.

## Tests that need ffmpeg
- ffmpeg and ffprobe are only a reference in tests (ADR 0005: no video runtime in the product).
  `core/video/tests` finds them on the PATH or in `SKYWIN_FFMPEG_DIR`. Without them, those tests
  print `SKIPPED`.

## Build (Windows)
- Toolchain: `stable-x86_64-pc-windows-gnu` plus WinLibs MinGW. Dot-source `scripts/env.ps1`,
  or source `scripts/env.sh`, first.
- A running `skywin-core.exe` locks the binary, so stop the demo before `cargo test -p skywin-core`.

## Review rules
- Any change to commands, authority, tiers or alerts needs a test, unit or e2e
  (`core/api/tests/e2e.rs`).
- px4sim results are not evidence about PX4. Mark SITL-dependent gate items open until they
  pass on PX4 SITL.
