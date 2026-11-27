# ADR 0002: Client API — WebSocket + JSON with generated TypeScript types

Status: accepted (2026-11-26)

## Decision
- Clients connect to `/ws` and speak tagged JSON (`core/proto/src/api.rs`). The schema is
  versioned by `SCHEMA_VERSION`, which the core sends in its `hello` message.
- The TypeScript types in `clients/shared/src/schema/` are generated from the Rust types with
  ts-rs (`cargo test -p skywin-proto`). Never edit them by hand.
- Every client request carries a `req_id` and gets exactly one `reply`; nothing is
  fire-and-forget.
- The core pushes snapshots at 10 Hz, and pushes alert changes as soon as they happen.
- Tier 2 and 3 commands use a two-step flow. The core answers `confirm_required` with a
  single-use token bound to the session. It runs the permission, authority and state checks
  again at `confirm`.

## Why not protobuf
JSON can be read in browser devtools and in the session recordings. Generated types already
give us one contract shared by Rust and TypeScript. Revisit for remote viewers over Starlink
(phase 4) if bandwidth matters.
