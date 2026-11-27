# Phase 0 and 1 gate: verification status

This is a living checklist for plan section 16. Each item names its evidence: a test, a file or
a recording. Items marked **open** are not done yet. "px4sim" means the evidence comes from the
simulator in `sim/`, not from PX4 SITL (see ADR 0006).

## Phase 0: Foundations

| Item | Status | Evidence |
|---|---|---|
| ADRs: core language, client framework, API schema, map format, video approach | done (video proposed) | `docs/adr/0001`–`0006` |
| PX4 SITL environment and link-fault tools running in CI | **partly done** | Link-fault proxy `sim/linkfault` and px4sim run in CI (`.github/workflows/ci.yml`). PX4 SITL is **open**. |
| Design tokens and the three themes, reviewed with one operator | **built; review open** | `clients/shared/src/tokens.css` (day, night, sunlight) |
| Interview operators; first templates and checklists | **open** | — |

## Phase 1: Core + pilot station

| Item | Status | Evidence |
|---|---|---|
| Link manager connects and reconnects, with link statistics; survives 50% loss and 2 s latency | done (px4sim) | e2e `link_survives_50pct_loss_and_2s_latency_then_drop_and_recovery` (reconnects in under 3 s); `failover_to_backup_and_back`; `core/links/src/stats.rs` tests |
| Command service: permission, tier and ACK handling unit-tested; every command in the audit log (SE-02) | done | `core/commands` tests; e2e `flight_with_permissions_authority_tiers_and_audit` and `ack_timeout_is_reported_after_retries` |
| The core enforces accounts and roles; verified by sending forbidden commands from a modified client (SE-01) | done | The e2e client sends raw JSON: observer and payload commands give `not_permitted`; no authority gives `no_authority`; another session's token gives `confirmation_expired` |
| Alerts in four levels; critical banner within 500 ms (UI-01) | done (px4sim) | e2e `critical_alert_reaches_client_quickly`. The test bound of 800 ms includes px4sim's 2 Hz SYS_STATUS period; the core adds at most one 100 ms tick. Checked in the browser (critical banner, tones, stale greying). |
| Confirmation tiers working for every command in tiers.yaml (UI-03) | done | `config/tiers.yaml`; `policy.rs` refuses to load a dangerous command below tier 3; e2e tier 2 and tier 3 flows |
| Day, night and sunlight themes pass an outdoor readability check (UI-04) | **open** (needs an outdoor check) | — |
| Link-fault test suite passing | done (px4sim) | e2e tests above, run on every commit |

## Requirements touched in phase 1

- NF-04: commands run in their own tasks, so a slow ACK never stalls the snapshot stream. A
  dropped client keeps authority for the 15 s grace period. A reconnect never re-sends a
  command (`clients/shared/src/api.ts`).
- Safety principle 3 (stale data): every value group carries its age. The UI greys it and
  shows how old it is. A lost connection to the core freezes the display and says so.
- NF-09: every audit entry records `core_version`, user, roles, station and aircraft.
- NF-01: the core sends a 1 Hz GCS heartbeat, so PX4's own link-loss failsafe works. The core
  never commands on its own.
