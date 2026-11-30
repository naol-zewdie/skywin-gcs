# Phase 2 gate: verification status

This is plan section 16, "Phase 2: Procedures, missions, records (MVP)". Evidence names a test
or a file. **Open** items are not done. "px4sim" means the evidence comes from the simulator
in `sim/`, not from PX4 SITL (see ADR 0006).

| Item | Status | Evidence |
|---|---|---|
| The procedure engine runs the full seven phases; skipped steps need an override with a reason (PR-01 to PR-03) | done (px4sim) | `config/procedures/standard.yaml` has 7 phases. `core/procedures` tests cover phase order, roles, value limits, overrides needing a reason and the override role, and closing. The e2e test `full_procedure_from_plan_to_closed_record` covers the full run: an out-of-range wind value is overridden at tier 3 with a reason, and the override is recorded. `roles_gates_and_failed_verification` checks separation of duties. |
| Three mission templates with validation and read-back verification (MD-01) | done (px4sim) | `config/templates/` holds survey, patrol and corridor. `core/missions` tests cover line generation, laps and parameter clamping. Validation returns pass, fail or unknown, and terrain is always **unknown** until an elevation model exists. Upload then read-back compares item by item. The e2e test checks that a corrupted read-back fails and leaves the mission unverified. |
| A mission record is created for every SITL flight with all fields (DP-01) | done (px4sim); **SITL open** | `core/records` (SQLite). The e2e test checks crew, aircraft, mission plan, procedure results with overrides, take-off and landing times, flight time, commands including refused ones, alerts, outcome, core version and tlog path. |
| MVP field trial: a real flight with QGroundControl as backup, crew feedback recorded | **open** | — |

## Launch gates

The Launch phase declares `gates: [arm, takeoff]`. Inside the command service, the core refuses
Arm and Take-off for that aircraft until two things hold:
- every earlier phase is done;
- every Launch step has passed or been overridden.

At that moment the automatic checks run again against live telemetry. So a battery that has
dropped since it was checked blocks launch, unless a commander overrides it with a reason.

Tests: the `procedures` unit test `launch_gate_blocks_arm_until_ready`, and both e2e tests.

## Not done in this phase (by design)
- **Geofence upload:** there is no `geofence loaded` check yet. Fence upload
  (`MAV_MISSION_TYPE_FENCE`) belongs with the what-next engine in phase 3.
- **Terrain clearance:** reported as unknown until offline elevation packages exist (phase 3).
- **Battery estimate:** uses a configured planning consumption (`mission_limits`). Calibrating it
  from FlightLens history is phase 3 (DP-02/03).
- **Mission planner:** convex survey areas are covered exactly. Concave areas are covered by
  their extent on each line (over-coverage, never under-coverage).
