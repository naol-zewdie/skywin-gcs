# ADR 0001: Core service in Rust

Status: accepted (2026-11-26)

## Context
The core is the only process that talks to aircraft. It runs for hours, must survive link
faults and client crashes, and enforces every safety rule (plan sections 4, 5 and 12).

## Decision
Write the core in Rust (tokio). MAVLink comes from `rust-mavlink` 0.21 (`dialect-common`),
generated from the same XML as PX4.

On Windows we use the `x86_64-pc-windows-gnu` toolchain with WinLibs MinGW-w64 (dlltool and
gcc), so no Visual Studio install is needed. `scripts/env.ps1` and `scripts/env.sh` put both on
PATH.

## Consequences
- Memory safety and no garbage-collection pauses in the long-running process.
- The module boundaries follow plan section 12, one crate each: links, vehicle, commands,
  alerts, recorder, auth and api. The language matters less than these boundaries.
- C-backed crates (for example SQLite in phase 2) build with the MinGW gcc.
