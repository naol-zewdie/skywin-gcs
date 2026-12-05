# Changelog

Each release names its version here (`## X.Y.Z`); `scripts/build-release.ps1` refuses to pack
a version without a section. Phases follow the design and build plan (section 17).

## Unreleased

Phase 6: hardening.
- MAVLink 2 message signing with one key per aircraft (SE-03): keys made, rotated and loaded by
  an admin from the Keys page, stored encrypted, every outgoing frame signed, incoming frames
  checked, signing alerts and status. Needs checking on PX4 SITL and the bench.
- Signed release packages, installed by an admin with the core stopped, with rollback to the
  previous version (SE-05). `skywin-release` packs and signs; `skywin-core update` installs.
- The pilot, payload and commander stations in Amharic, chosen per station in the status bar
  or on the sign-in page (NF-07). Alerts, the message log, confirmations and what-next lines
  written by the core are translated too: the core sends each as an English template with its
  values; command replies and notices to other stations too. The translation still needs review
  by operators. Procedure steps, mission templates and maintenance items are translated by their
  English, so their versions do not change. The operations pages are translated too, with the
  language picker on their sign-in page and sidebar.
- Display units per station: metric, metric with km/h, or aviation (ft, kn, ft/min, NM). The
  core stays in SI; figures in core-written text keep their SI value with the converted one
  added.
- The core holds a lock on its data folder: a second core on the same data is refused.
- Ready for the people-side of the gate: the operator trial protocol with injected faults and
  run sheets (`docs/operator-trial.md`, `scripts\demo.ps1 -Trial` for the supervisor's fault
  console), the Amharic review sheet (`npm --prefix clients run am-review`) and the sign-off
  form (`docs/sign-off.md`).
- Offline map packages per operating area (NF-05): `skywin-maps` builds signed PMTiles
  packages with elevation; `skywin-core maps install|list|rollback` installs them with the core
  stopped, audited, with rollback. The core serves their tiles to the stations (Offline map
  button), and mission checks use them: Offline map (the route is inside an installed map) and
  Terrain clearance (the lowest height above the ground along the route). Validation checks are
  now translated. Real packages for Skywin's areas still need source imagery.
- Phase 5 follow-ups: gimbal yaw frame from the gimbal's flags; roll about the boresight in
  geolocation; several aircraft with payloads at one station.

## 0.1.0

Phases 1 to 5: core, links and simulator; pilot station; missions, procedures and records;
what-next and fleet; handover, payload and commander stations, TLS, operations server; payload
video, geolocation, live view, bookmarks and replay export.
