# ADR 0004: Maps — MapLibre GL JS, offline first

Status: accepted (2026-11-26)

## Decision
MapLibre GL JS 4.7. The default basemap is a themed blank canvas with range rings around home,
so the map works with no network. The OpenStreetMap raster layer is opt-in ("Online map").

Offline packages per operating area will be PMTiles (vector + raster) plus a terrain model. They
will be built by `maps/` scripts in phase 3 and installed through the controlled update process.

## Implementation (2026-12-05)
- Packages are raster PMTiles v3 (PNG, JPEG or WebP, uncompressed directories) plus `.hgt`
  elevation, in the signed release-package format with format `skywin-map`. A release package
  can never be installed as a map, or the reverse. `core/maps` writes and reads PMTiles itself,
  with no runtime dependency.
- The core serves tiles at `/maps/{area}/{z}/{x}/{y}`, so stations need no PMTiles code. The
  hello lists the installed areas.
- Mission validation uses the installed coverage and elevation (the `Ground` trait in
  `core/missions`).
- Vector tiles are not supported yet.

## Consequences
The map style is built once with every layer. Theme and basemap changes only change paint
properties and visibility; restyling would drop the overlay sources.
