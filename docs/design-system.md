# Pilot station design system

The station is used for hours, outdoors and at night, often under pressure. The aim is to
read the aircraft's state at a glance and always see the safe next action. Tokens live in
`clients/shared/src/tokens.css`. Components use only those tokens.

## Colour carries meaning

The chrome (backgrounds, text, buttons) is monochrome slate. Colour appears only where it
means something, following avionics conventions:

| Token | Day | Meaning |
|---|---|---|
| `--route` | `#B4228F` magenta | Route and track flown, home marker |
| `--selected` | `#0B7A8F` cyan | Values the operator set: take-off altitude, chosen mode |
| `--ok` | `#1C7F45` green | Engaged, healthy, link up |
| `--warn` | `#A35A00` amber | Warning |
| `--crit` | `#C41D24` red | Critical; also "Armed" |

Every status pairs colour with a shape and words:
- **Alerts:** a triangle for critical, a diamond for warning, a circle for caution.
- **Link dot:** a circle when up, a diamond when degraded, a square when down.

## Themes
- **Day:** fog background, white surfaces.
- **Night:** dark, with no bright surfaces. Even the main button is a dim slate.
- **Sunlight:** black on white, 2 px strokes, larger type, no grey text.

## Type
Barlow and Barlow Semi Condensed are bundled through @fontsource, so the station works
offline.
- Barlow is the interface face.
- Semi Condensed is for readouts (flight strip, telemetry values, HUD, dialog titles).
- Figures are tabular, so changing numbers don't jitter.
- Labels are sentence case and never all caps.

## Layout
```
┌ flight strip: aircraft · mode · motors · battery · link · GPS · authority ┐
├ banner (critical/warning only) ───────────────────────────────────────────┤
│ map, full height                                 │ instrument rail         │
│                                                  │  attitude               │
│                                                  │  authority row          │
│                                                  │  next action (large)    │
│                                                  │  hold/mission/return/land│
│ map tools                                        │  emergency (folded)     │
├ alert drawer: one quiet line, or the list ───────┤  telemetry rows         │
```
- The rail is one continuous surface divided by rules, not a stack of cards.
- Radius follows hierarchy: 12 px for overlays, 8 px for controls, 4 px for tags.

## Interaction rules
- **One large next action, chosen by flight state** (`nextAction` in `pilot/src/commands.ts`):
  - on the ground: Arm, then Take off;
  - in the air: Return home;
  - while returning: Land here.
- Disabled controls say why.
- Dialogs name the action on their confirm button. Tier 3 dialogs need a reason, then a
  2-second hold.
- Alert sounds are off by default. A bell switch in the top bar turns them on, and each
  browser remembers the choice. When on, a critical alert repeats until acknowledged and a
  new warning sounds once.
- The rail has four views: **Fly** (attitude, next action, telemetry), **Checklist** (the
  guided procedure), **Plan** (template, drawing, settings, validation) and **Records**.
- **Planning colours:** points the operator draws on the map are cyan ("selected"). The planned
  route is dashed magenta and the flown track is solid magenta.
- **Validation results:** pass is a green tick, fail a red cross, and unknown an amber circle
  with the reason. Unknown is never shown as a pass.
- **Checklist steps:**
  - each step shows who must do it;
  - finished steps show who did them and when;
  - locked phases show a lock and their count;
  - "Override" appears only where it is the way forward: a failed step, an automatic check that
    is not passing, or a gating check.
- Motion is limited to the dialog opening and the unacknowledged critical banner. It is
  switched off under `prefers-reduced-motion`.
