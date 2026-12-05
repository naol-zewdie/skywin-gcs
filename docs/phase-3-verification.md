# Phase 3 gate: verification status

This is plan section 16, "Phase 3: What-next, survey display, data platform". **Open** items are
not done. "px4sim" means the evidence comes from the simulator, not from PX4 SITL (see ADR 0006).

| Item | Status | Evidence |
|---|---|---|
| What-next outcomes match PX4 behaviour in SITL for link loss, low battery and geofence (UI-02) | done (px4sim); **SITL open** | `core/whatnext` tests cover the plan's own examples, unknown values never being guessed, and disabled or dangerous actions being flagged. The e2e test `what_next_predicts_what_the_aircraft_then_does` reads the PX4 version and parameters, predicts link loss both near home and 200 m out, then cuts the link. The simulator returns after the predicted 10 s and climbs to the predicted 30 m. |
| Survey coverage display matches the flown lines (MD-02) | done (px4sim) | `core/missions/src/progress.rs` tests cover distance along the route, lines, photos planned, time to finish and battery at finish. The e2e test `survey_progress_lines_and_photos` flies a survey and checks that lines complete in order and that camera triggers stay close to the plan. |
| Logs reach FlightLens automatically, including after an offline period (DP-02) | done, against a FlightLens test double | `core/sync` tests cover the upload, the verdict, a missing file, an unconfigured station and backoff. The e2e test `flight_log_reaches_flightlens_and_fleet_counts_it` starts with FlightLens refusing (503): the log stays queued, then goes through when FlightLens recovers, and the verdict, score and report link are written into the record. **Open:** a run against the real FlightLens server. |
| Maintenance counters and fleet states correct over 20 simulated flights (DP-03, DP-04) | done (px4sim) | `core/records/src/fleet.rs` tests cover 13 flights, 26 h, an overdue inspection, reset by "mark done", battery cycles, the state priorities and a problem verdict. The e2e test `flight_log_reaches_flightlens_and_fleet_counts_it` covers a real flight, battery 7, and the maintenance permissions. The e2e test `twenty_flights_count_hours_cycles_and_maintenance` flies 20 hops through the simulator with two batteries and limits scaled down (inspection every 18 s of flight, 10 cycles): flights counted after each one, hours equal to the sum of take-off to landing in the 20 records, the inspection coming due (Check required), reset by "mark done" and due again, the motor item counting every flight, and both batteries at their cycle limit. |
| Offline map packages built and installed for one operating area (NF-05) | done for the pipeline; **open** for Skywin's areas | `skywin-maps build` packs XYZ/TMS tiles into PMTiles with `.hgt` elevation and signs them (format `skywin-map`); `skywin-core maps install/rollback/list` installs them with the core stopped, audited. `core/maps` tests cover PMTiles ids, directories and dedup, build, install, rollback and a package of another format. The e2e tests in `core/api/tests/maps.rs` install a package, check the hello, serve tiles, plan inside, outside and over a hill (terrain clearance fails), and refuse to start on a damaged package. `scripts\demo.ps1 -Maps` shows a synthetic area. **Open:** packages built from real imagery and elevation for Skywin's operating areas. |

## How it works

- **What next.**
  - The core asks each aircraft for AUTOPILOT_VERSION and the failsafe parameters (read-only requests, every 3 s until it has them).
  - It decodes PX4's integer parameters correctly; PX4 sends their bits inside the float field.
  - It reads them through `config/px4-params/px4-v1.yaml`, which applies to PX4 1.13 to 1.15. Any other version shows every outcome as unknown.
  - Estimates use PX4's own speeds, return altitude and RTL_MIN_DIST. Within that distance of home, RTL does not climb and lands at home.
  - Battery time comes from the consumption measured over the last 1 to 3 minutes in the air.
- **Flight logs.**
  - Each mission record writes its own tlog: that aircraft's frames while the record is open.
  - On close, the log is fingerprinted (SHA-256) and queued in `data/records.db`.
  - The sync agent posts it to FlightLens (`POST /api/logs`), labels the aircraft, then polls for the verdict.
  - Network errors and busy answers (503) retry with backoff up to 5 min, without limit. Answers that FlightLens marks as final mark the log failed.
- **Fleet.**
  - Flight hours come from records (take-off to landing).
  - Maintenance items count hours since they were last marked done; the rules are in `config/maintenance.yaml`.
  - Battery cycles count flights flown with each number from the checklist's `battery_id` step.
  - An aircraft shows Flying, then In maintenance, then Check required (an item overdue, or a FlightLens problem verdict), otherwise Ready, in that priority.

## Known limits

- **Open records lost on restart.** Open procedure runs live in memory, so a core restart abandons an open record: its steps so far are saved, but the run cannot continue.
- **No real FlightLens test yet.** Real FlightLens runs on `127.0.0.1:3001` in `config/station.yaml`, but this phase was tested against a test double.
