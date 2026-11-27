# ADR 0006: px4sim for development; PX4 SITL remains the reference

Status: accepted (2026-11-26)

## Context
The plan requires PX4 SITL in CI with link-fault injection. The development PC has no
Docker and no SITL yet.

## Decision
- `sim/px4sim` reproduces what a GCS sees from PX4. That includes heartbeats and custom modes,
  the telemetry set at PX4 rates, COMMAND_ACK including refusals, STATUSTEXT, TIMESYNC,
  low-battery and GCS-loss failsafes, and injectable faults.
- `sim/linkfault` is a UDP proxy that adds loss, latency and drops. Together these drive the
  core's end-to-end tests on every commit.
- px4sim is **not** evidence of correct behaviour against real PX4. Phase-gate items marked
  "SITL" stay open until they pass against PX4 SITL (Docker or WSL). The link and config
  formats are the same, so you only point the core at SITL.
