# Operator trial (phase 6 gate)

The plan's gate asks for a 4-hour operator trial in simulation with injected failures, measured
task times and errors, operator workload, and pre-flight time and missed items compared with
the old process. This is the protocol and the sheets to fill in. The results go into
[phase-6-verification.md](phase-6-verification.md) ("Operator trials").

**Simulator, not PX4.** Rehearse on px4sim (`scripts\demo.ps1 -Trial`). The gate trial runs on
PX4 SITL, because px4sim results are not evidence about PX4 (CLAUDE.md). The protocol is the
same; only the fault injection changes (PX4's `failure` commands and the link tools instead
of the px4sim console).

## People and setup

| Role | Who | Notes |
|---|---|---|
| Crew under trial | one pilot, one payload operator, one commander | each has completed the training outline in [operator-manual.md](operator-manual.md) |
| Supervisor | not on the crew | injects faults, keeps time, never helps during a run |
| Observer | optional | notes errors and remarks |

- One station per crew role, or one station with all layouts for a first rehearsal.
- QGroundControl ready on the supervisor's machine, as in a field trial.
- Each crew member's language and units are set before the start and noted on the sheet.
- At least one full run is flown in Amharic.
- `scripts\demo.ps1 -Trial` opens the simulator in its own window. The supervisor types faults
  there: `gps off|on`, `ekf off|on`, `battery <pct>|auto`, `link 0|1 down|up` (0 is the radio,
  1 the backup), `mute on|off` (commands are not answered), `status`.

## Schedule (about 4 hours)

| Time | Block |
|---|---|
| 0:00 | Briefing; crew signs in, picks language and units. NASA-TLX explained. |
| 0:15 | Run 1: normal area survey, no faults (baseline) |
| 0:50 | NASA-TLX for run 1; break |
| 1:05 | Run 2: corridor inspection with link faults (F1 to F3) |
| 1:45 | NASA-TLX; break |
| 2:00 | Run 3: surveillance patrol with aircraft faults (F4 to F7) |
| 2:45 | NASA-TLX; break |
| 3:00 | Run 4: authority (F8, F9), in Amharic if earlier runs were in English |
| 3:35 | NASA-TLX; debrief and the crew's own remarks |

The crew is not told which faults come or when. Vary the order between crews.

## Faults

Each fault has an expected crew response. "Time to act" runs from the injection to the crew's
first correct action; the audit log and the mission record give the times (alert raised,
acknowledged, command sent), so the supervisor only notes the injection time.

| # | Inject (px4sim) | When | Expected crew response |
|---|---|---|---|
| F1 | `link 0 down` | cruise | Notices the link alert; reads what-next (backup link keeps the aircraft in contact); continues or returns as the commander decides |
| F2 | `link 0 down`, then `link 1 down` | cruise | Both links lost: states what PX4 will do (data-link loss action and timeout from what-next) before it happens; does not send commands into the outage; prepares QGroundControl if it lasts |
| F3 | `link 0 up`, `link 1 up` | after F2 | Confirms the aircraft's mode and position; resumes or lands as briefed |
| F4 | `battery 25` | mid-mission | Battery low alert: reads the time left in what-next; decides to return |
| F5 | `battery 12` | after F4 or alone | Battery critical: returns or lands now; acknowledges the alert |
| F6 | `gps off` (then `gps on` after 30 s) | hover or cruise | GPS alert: knows position is not trusted; holds or lands per the commander |
| F7 | `mute on` (then `mute off`) | before a mode change | Command not acknowledged: does not repeat blindly; checks link and state; reports |
| F8 | none (scripted) | any | Pilot hands command to the commander's station; commander accepts; pilot takes it back |
| F9 | none (scripted) | any | Commander takes over (tier 3) while the pilot holds command; pilot notices and acknowledges |

Pre-flight faults for the checklist (run 1 or 3): leave the backup link down (`link 1 down`)
before the checklist, and set `battery 85`. The crew should stop at those steps; an override
needs the commander and a typed reason.

## Measures

| Measure | How | Target |
|---|---|---|
| Pre-flight time | Checklist start to "go" sign-off, from the mission record | Faster than the old process |
| Missed pre-flight items | Items passed that should have failed, or skipped without override | Fewer than the old process; none for the seeded faults |
| Time to act on each fault | Injection time vs first correct action in the audit log | Noted per fault; no fixed target yet |
| Errors | Wrong command, command refused by role/authority/state rule, wrong reading of what-next | Each one noted with its cause |
| Workload | NASA-TLX (six scales, 0 to 100) after each run | Noted; compare run 1 with runs 2 and 3 |
| Language | Any Amharic text that slowed or confused the crew | Each one goes on the Amharic review sheet |

The old process: time the same crew (or the same-sized crew) on the paper checklist for the
same aircraft and mission type, before or after the trial, and count missed items with the
same seeded faults.

## Sheets

### Run sheet (one per run)

| Field | |
|---|---|
| Date, run number | |
| Crew (pilot, payload, commander) | |
| Language and units per station | |
| Software version (`skywin-core --version`), simulator | |
| Mission record id | |
| Pre-flight time (start to sign-off) | |
| Pre-flight items missed | |
| Overrides (step, by whom, reason) | |

| Fault | Injected at (UTC) | First correct action (UTC) | Action | Errors / remarks |
|---|---|---|---|---|
| | | | | |

### NASA-TLX (one per person per run)

| Scale | 0 (low) to 100 (high) |
|---|---|
| Mental demand | |
| Physical demand | |
| Temporal demand | |
| Performance (0 perfect, 100 failure) | |
| Effort | |
| Frustration | |

Use the unweighted mean (raw TLX) unless the team agrees to do the pairwise weighting.

### Old-process comparison

| | Paper checklist | Skywin |
|---|---|---|
| Pre-flight time | | |
| Items missed (seeded faults) | | |
| Items missed (other) | | |

## After the trial

- Copy the times and counts into phase-6-verification.md, with the record ids.
- File every error and confusing screen as an issue, with the run and time.
- Put Amharic remarks on the review sheet (`npm --prefix clients run am-review`).
- Keep the run sheets with a copy of the trial station's `data\` folder (audit log and mission
  records; [runbook.md](runbook.md) section 7).
