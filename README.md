# Skywin GCS

An operations ground control station for Skywin's PX4 aircraft. A **core service** owns the
aircraft links and enforces every safety rule. Pilot, payload, commander and browser stations
are clients of the core. QGroundControl remains the tool for setup and calibration.

This repository holds **phases 0–1** of the build plan:
- the core service;
- the pilot station;
- the simulation and link-fault tools.

See [docs/phase-1-verification.md](docs/phase-1-verification.md) for what is verified and what
is still open.

```
core/        Rust workspace (one crate per module, plan section 12)
  proto/       client API schema (generates TypeScript types), MAVLink codec, PX4 modes
  links/       UDP/TCP/serial links, loss/RTT/RSSI stats, primary/backup failover, router
  vehicle/     one source of truth per aircraft, with the age of every value
  commands/    permission matrix, command authority, confirmation tiers, COMMAND_ACK, audit
  alerts/      four alert levels, de-duplication, acknowledgement
  recorder/    hash-chained audit log, per-session tlog + events
  auth/        accounts (Argon2id), station-bound sessions
  api/         skywin-core binary: config, runtime, WebSocket API, CLI
clients/     npm workspace: shared/ (tokens, API client, map, HUD, alerts) and pilot/
sim/         px4sim (simulated PX4 quad) and linkfault (loss/latency/drop proxy)
config/      station.yaml, tiers.yaml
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

Open http://127.0.0.1:8710 and sign in as `pilot` with the password `skywin-demo`. The demo
also creates `payload`, `commander` and `observer` accounts, for simulation only.

Then try this sequence:
1. Take authority.
2. Arm (tier 2).
3. Take off.
4. Mission.
5. Return.

Use a second browser window as `commander` to try a take-over (tier 3).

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
