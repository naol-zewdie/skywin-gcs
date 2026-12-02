# ADR 0007: Operations server in Rust, stations push copies

Status: accepted (2026-12-01)

## Context
Plan sections 10 and 14 call for an operations server with PostgreSQL. It receives mission
records, flight logs and audit logs from field stations and serves fleet and maintenance
views. Stations must fly without it (NF-06). The plan allows Rust or Python (FastAPI).

## Decision
- **Rust** (`server/`, binary `skywin-server`). It shares the record and audit types, the
  hash-chain check and the TLS code with the core, so the station and the server cannot
  disagree about what a record or an audit entry is. PostgreSQL is reached through
  `tokio-postgres` (pure Rust, no C toolchain).
- **Stations push; the server never pulls or commands.** The core's sync agent
  (`core/sync/src/ops.rs`) sends the following whenever the server is reachable:
  - the audit log, in order;
  - closed records;
  - later FlightLens analyses;
  - flight logs.

  Everything waits in the station's SQLite and audit file meanwhile.
- **Every upload is idempotent.** A retry after a lost answer changes nothing:
  - the same record, log or audit entries again are accepted;
  - a *different* one under the same identity is refused (409) and shown to the operator.

  The server enforces three rules:
  - closed records never change;
  - a log must match its SHA-256;
  - audit entries must continue the station's hash chain from where the server's copy ends.
- **A record has two parts.**
  - **Body:** fixed at close.
  - **FlightLens analysis:** arrives later and may be updated.
- **Stations authenticate with a per-station key.**
  - It is created by `skywin-server stations add <name>` and shown once. The server stores
    only its SHA-256.
  - Re-adding a station replaces its key, for example after a lost laptop.
  - A station can write only its own records.
- **TLS beyond localhost, on both sides.**
  - The server refuses a network `listen` without TLS.
  - The station refuses a non-local `http://` server URL.
  - Stations trust the server's certificate (or internal CA) from `ca_file`, not the public
    web PKI.
- **Operations-centre users sign in** with the same account format as the core (Argon2).
  Sessions last 12 hours. Reading is open to any signed-in user; the server has no write
  endpoints for users.

## Consequences
- **Tests run against a real PostgreSQL.** `server::testing::TempPg` runs a throwaway cluster
  from the portable build in `tools/pgsql` (git-ignored) or `SKYWIN_PG_BIN`. Without one, the
  database tests print `SKIPPED` and pass, so CI needs PostgreSQL installed to count them.
- **No database TLS.** The server reaches PostgreSQL without TLS; it is meant to sit next to
  it (same host or Docker network).
- **Logs are held in memory.** A log upload is limited to 1 GiB and is held in memory while
  it is checked. Streaming can come later if logs grow.
- **Maintenance rides on the audit log.** Stations already audit every "mark done" and
  service-status change. The server rebuilds the maintenance history from those entries and
  derives fleet states with the station's own function (`skywin_records::fleet::derive`) and the
  same rules file, so the two views cannot drift apart.
- **The operations pages** (`clients/ops`) are served by the server from `web_dir` and are
  read-only.
- **FlightLens bridge.**
  - **What it sends:** the server sends each log no station has sent itself to FlightLens's upload API, and stores the verdict.
  - **Verdicts back to stations:** stations pull final verdicts back, since the server never pushes to stations.
  - **No downgrades:** a final analysis on the server is never replaced by one that is still waiting.
  - **De-duplication:** FlightLens de-duplicates logs by content, so a station and the server both sending one is harmless.
  - **HTTPS:** an `https://` FlightLens needs `ca_file`, as the station's link to this server does. Skywin trusts no built-in certificate authorities.
- **Still open:**
  - the remote viewer relay (live state and video);
  - running the Docker Compose deployment (`deploy/`) once on a Linux host; it is written but has not been run.
