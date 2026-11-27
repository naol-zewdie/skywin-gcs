# ADR 0003: Clients — React + TypeScript + Vite, browser first

Status: accepted (2026-11-26)

## Decision
- The clients are React 18 + TypeScript + Vite in an npm workspace (`clients/`).
- `shared/` holds the design tokens, API client, map, HUD, alerts and confirm dialog.
- Each station is its own app; phase 1 builds `pilot/`.
- The core serves the built station (`static_dir`), so a field laptop needs only one process
  and a browser.
- Tauri packaging (plan section 12) is deferred to the hardening phase. It wraps the same build
  and adds signed installers (SE-05).

## Consequences
- The Tauri toolchain (WebView2 SDK) is not needed during phases 1–5.
- Fonts are system fonts and nothing loads from a CDN, so the station works offline (NF-05).
