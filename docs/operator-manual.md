# Skywin GCS operator manual

For pilots, payload operators, commanders and observers at a field station. Admins also need
[runbook.md](runbook.md). This manual describes version 0.x. Anything marked **(to confirm on
PX4)** has only been checked against the simulator and must be confirmed on Skywin's PX4
version before operators rely on it.

## 1. What the station is, and what it is not

- The **core** runs on the field station laptop. It is the only program that talks to the
  aircraft. The station pages in the browser talk only to the core.
- **PX4's own failsafes are the safety net.** If the station, the core or the link fails, PX4
  acts on its own: return, land or hold, as set in its parameters. The Fly page shows what each
  failsafe will do (section 5.4).
- The station **never commands on its own.** A reconnect, a reload or a lapsed authority never
  sends anything to the aircraft. Only an operator's confirmed command does.
- Keep the RC transmitter, or QGroundControl with the aircraft's signing key, ready as a
  backup on every flight (see the runbook, "Backup control").

## 2. Signing in

1. Open the station address (for example `https://field-station-1.local:8710`).
2. Choose the language at the top right (**Language / ቋንቋ**). The choice is kept on this
   screen.
3. Choose the **station type**:
   - **Pilot**: flight controls, checklists, mission planning.
   - **Payload**: camera and gimbal, points of interest, video.
   - **Commander**: every aircraft, handovers and emergency take-over.
   - **Viewer**: read only, 2 updates a second, for slow remote links.

   The station type is only a layout. What you may do depends on your account's roles. If
   your roles do not allow the layout, you get the viewer layout.
4. Enter your username, password and the **station name**. The station name identifies this
   screen in the audit log and in handovers, so use the name painted on the laptop.

The line under the button shows whether the core is reachable. If it says the core is not
reachable, see the runbook.

## 3. Reading the screen

### 3.1 Flight strip (top)

Aircraft, mode, battery, link, GPS and the UTC clock in large readouts. On the right: units,
language, theme (day, night, sunlight), sound, and your name.

- **Grey with an age** ("12 s") means the value is **stale**: it is the last reading, not a
  live one.
- **"—"** means **unknown**. The station never shows 0 for a value it does not have.
- Status is never colour alone: each state has a shape and a word.

### 3.2 Units

Choose units in the strip: **Metric** (m, m/s, km), **Metric with km/h**, or **Aviation** (ft,
kn, ft/min climb, NM). Only this screen changes; the core and the records stay in metres and
m/s. Where the core writes a figure into a sentence (a confirmation, an alert, a what-next
line), the metric figure stays and the converted one follows in brackets: "15 m (49 ft)".

### 3.3 Alerts

Alerts sit on the right, critical on top. Each has a title, **what to do**, and the raw source
when you open it (the PX4 message or the measured value).

| Level | Shape | Meaning |
|---|---|---|
| Critical | red, a repeating two-tone until acknowledged | Act now (for example "battery critical: Land now"). |
| Warning | amber, one tone | Act soon. |
| Caution | outlined | Check before the next flight. |

Acknowledging silences an alert. It stays listed while the condition holds. The main alerts:

| Alert | What to do |
|---|---|
| No telemetry | PX4's link-loss failsafe acts on its own. Check radios and antennas; have the backup ready. |
| Link down / degraded | Check the radio, antenna and cable; move closer or improve line of sight. The core keeps using any other link. |
| Flying on backup link | The primary link is not reaching the aircraft. Check it before the backup degrades too. |
| Battery low / critical | Return home and land soon / land now. |
| Battery cell imbalance | Do not take off on this pack. |
| GPS degraded / stale | On the ground: wait for a 3D fix. In the air: expect drift, consider returning. |
| Estimator (AHRS/EKF) unhealthy | On the ground: do not arm. In the air: land as soon as safe, be ready for manual control. |
| Pre-arm checks failing | Read the PX4 messages before arming. |
| Messages fail the signature check | The aircraft may hold another key, or someone is replaying its messages; it may ignore this station. Do not take off; tell the admin. |
| Aircraft does not sign / no signing key | Anyone on the radio channel could command it. The admin loads a key (runbook). |

## 4. Command authority

Only one station at a time may fly each aircraft. The camera has its own, separate authority.

| Action | Who | Confirmation |
|---|---|---|
| Take command / release command | pilot, commander | tier 1 |
| Request command, hand over, accept | pilot, commander | tier 2 |
| Decline a handover | pilot, commander | tier 1 |
| **Take over command** (emergency) | commander | **tier 3**, with a reason |
| Take / release camera control | payload, commander | tier 1 |

- If your station disconnects (crash, reboot), you keep authority for 15 seconds. Reconnect
  within that time and you still hold it. After that, nobody holds it. Nothing is sent to the
  aircraft either way.
- A take-over is recorded with its reason and the previous holder is alerted.

## 5. Flying

### 5.1 Confirmations

Every flight command asks for confirmation. The dialog says what the command will do and
expires after 20 seconds. Escape cancels.

- **Tier 2**: press the button in the dialog.
- **Tier 3** (force disarm, flight termination, take-over, loading a signing key): enter a
  reason, then **hold** the button for 2 seconds. The reason goes into the audit log and to
  the commanders.

### 5.2 The Fly page

- The **large button** is the action you most likely need now: Arm, then Take off; in the air,
  Return home; while returning, Land here; while landing, Hold position.
- The smaller buttons: Hold, Return, Land, Start mission, mode changes.
- Take-off altitude is entered in your altitude unit.
- Arming is refused until the launch phase of the checklist has passed.
- If a button is disabled, the reason is written under it ("Take command authority to fly",
  "Aircraft not connected").

The result of every command appears at the bottom: Accepted, Refused by aircraft, No
acknowledgement, and so on. "No acknowledgement" means the aircraft did not answer: watch the
telemetry before sending again.

### 5.3 Emergency commands

- **Force disarm** stops the motors even in the air. The aircraft will fall.
- **Flight termination** ends the flight as PX4 is configured to (parachute or motor stop).

Both are tier 3. Use them only to prevent greater harm.

### 5.4 What happens next

The Fly page lists what PX4 will do on link loss, low battery, geofence breach and other
failsafes, read from the aircraft's own parameters. Tap a line to see the parameters. Read it
before every flight: it is what the aircraft will do if you lose the station.

## 6. Missions and checklists

### 6.1 Planning (Plan tab)

1. Choose a template: area survey, corridor or patrol.
2. Click the points on the map; set the parameters.
3. Press **Plan and check**. The check reports problems (outside limits, too far, not enough
   battery for the reserve) and things it cannot know as "to check".

With an offline map installed for the area, two more checks use it:
- **Offline map**: whether the whole route is inside an installed map. A route that leaves it
  is "to check": the station would show no imagery there without a network.
- **Terrain clearance**: the lowest height above the ground along the route, from the map's
  elevation model, against the 20 m limit. The elevation model is accurate to about ±10 m;
  the check states it. Without elevation for the whole route it is "to check", never a pass.

The **Offline map** button on the map shows or hides the installed imagery; its tooltip names
the installed areas. **Online map** uses OpenStreetMap and needs a network.

### 6.2 Checklist (Checklist tab)

1. Start the checklist from the Checklist tab. It uses the mission you planned.
2. Phases open in order. Each step shows who must do it: pilot, payload, commander, or
   **Automatic** (filled from telemetry).
3. Tick manual steps, enter values (wind, battery number), **Upload and verify** the mission,
   then **Sign off**.
4. Automatic checks treat a missing or stale value as unknown, never as a pass.
5. A step that cannot pass may be **overridden** by the role named in the procedure, with a
   reason. Overrides stay visible in the record.
6. Gating checks are checked again live at arming and start.

### 6.3 Closing the record

After landing, finish post-flight and close the record as **Completed**, **Partial** or
**Aborted** (with a reason). A closed record never changes. Open it under **Records**: it
holds the timeline, alerts, commands, overrides, the flight log with its SHA-256, and the
FlightLens verdict when it arrives.

## 7. Payload station

- Take camera control first. Camera commands never move the aircraft and do not need flight
  authority.
- Point, centre, look down, take photo, start and stop recording.
- With video, the map shows the camera footprint and frame centre. Click the picture to find
  that point on the ground. Every point shows its **accuracy radius**. If there is no terrain
  data, the ray is near the horizon or the accuracy is too poor, **no point is given**.
- **Mark** keeps a point of interest. Press **B** to bookmark a moment in the recording.

## 8. Commander station

The Overview tab shows every aircraft: who flies it, from which station, and who controls each
camera. From there a commander hands over, accepts, or takes over (tier 3).

## 9. Fleet and records

- **Fleet**: each aircraft's state (Ready, Check required, In maintenance, Flying) with the
  reason, flight hours, maintenance items and the last FlightLens verdict. Batteries show
  cycles; retire a pack when it says so.
- **Records**: every mission record and whether it has reached the operations server.

## 10. Amharic

The station pages are translated, and so are alerts, the message log, confirmations and the
what-next lines, command results, messages from other stations, procedure steps, mission
templates and maintenance items. Still in English: PX4's own messages and the details of
procedure checks. The operations pages have the same language picker, on the sign-in page
and in the sidebar. Names and figures show as the core sends them. Report any unclear Amharic
wording to the admin; safety wording is reviewed before v1.0.

## Training outline

A new operator completes these on the simulator (`scripts\demo.ps1`) before a supervised flight:

1. Sign in with each layout their roles allow; switch language and units.
2. Read stale and unknown values: stop the simulator and watch the strip.
3. Take command, hand over to a second station, take over as commander (tier 3).
4. Plan an area survey, run the full checklist including an override, fly, land, close the
   record and read it.
5. React to injected faults: start the demo with `scripts\demo.ps1 -Trial` and have the
   instructor type them in the simulator window (`link 0 down`, `gps off`, `battery 20`,
   `mute on`), or use `linkfault` for a degraded link. Name what PX4 will do before it does it.
6. React to battery low and critical alerts.
7. Payload: geolocate a point, mark it, bookmark a moment.
8. Explain when force disarm and flight termination are justified.

Record each operator's completion date and the instructor in the station's training log.
