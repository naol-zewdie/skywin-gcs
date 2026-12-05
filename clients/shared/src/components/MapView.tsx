// Map: aircraft, heading, track, home and range rings. Works with no network: the default
// basemap is a plain themed canvas; the offline map areas installed on the core (NF-05) are
// drawn on it, and the online OpenStreetMap layer is opt-in.

import { useEffect, useRef, useState } from "react";
import maplibregl, { type GeoJSONSource, type Map as MlMap, type StyleSpecification } from "maplibre-gl";
import "maplibre-gl/dist/maplibre-gl.css";
import type { AircraftState } from "../schema/AircraftState";
import type { MissionItem } from "../schema/MissionItem";
import type { Poi } from "../schema/Poi";
import type { GeoPoint } from "../schema/GeoPoint";
import type { VideoState } from "../schema/VideoState";
import type { MapArea } from "../schema/MapArea";
import { Icon } from "./Icon";
import { t } from "../i18n";
import { UNIT_SYSTEMS, useUnitSystem } from "../units";
import { addFootprint, trailFeatures, type TrailEntry } from "../trail";

const RINGS_M = [100, 250, 500, 1000];
const NO_AREAS: MapArea[] = [];

/** Points the operator is drawing for a mission (cyan: operator-set values). */
export interface Drawing {
  /** "area" closes the shape; "points" and "line" stay open. */
  shape: string;
  points: [number, number][];
  /** Clicks add points; otherwise the drawing is only shown. */
  active: boolean;
  onAdd: (p: [number, number]) => void;
}

function css(name: string): string {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim() || "#888";
}

function circle(lat: number, lon: number, r: number): [number, number][] {
  const pts: [number, number][] = [];
  for (let i = 0; i <= 72; i++) {
    const ang = (i / 72) * 2 * Math.PI;
    const dLat = (r * Math.cos(ang)) / 111_320;
    const dLon = (r * Math.sin(ang)) / (111_320 * Math.cos((lat * Math.PI) / 180));
    pts.push([lon + dLon, lat + dLat]);
  }
  return pts;
}

/** One style with every layer; theme and basemap changes only touch paint and visibility. */
function style(): StyleSpecification {
  const empty = { type: "FeatureCollection" as const, features: [] };
  return {
    version: 8,
    sources: {
      osm: {
        type: "raster",
        tiles: ["https://tile.openstreetmap.org/{z}/{x}/{y}.png"],
        tileSize: 256,
        maxzoom: 19,
        attribution: "© OpenStreetMap contributors",
      },
      rings: { type: "geojson", data: empty },
      track: { type: "geojson", data: empty },
      route: { type: "geojson", data: empty },
      coverage: { type: "geojson", data: empty },
      draft: { type: "geojson", data: empty },
      camera: { type: "geojson", data: empty },
      trail: { type: "geojson", data: empty },
    },
    layers: [
      { id: "bg", type: "background", paint: { "background-color": css("--map-bg") } },
      // Hidden by default: tiles are only requested once the layer is visible.
      { id: "osm", type: "raster", source: "osm", layout: { visibility: "none" }, paint: { "raster-opacity": 0.9 } },
      { id: "rings", type: "line", source: "rings", paint: { "line-color": css("--map-grid"), "line-width": 1, "line-dasharray": [3, 3] } },
      // Survey coverage: the swath of each completed line, shaded in route colour.
      { id: "coverage", type: "fill", source: "coverage", paint: { "fill-color": css("--route"), "fill-opacity": 0.14 } },
      // Planned route: dashed magenta (flown track is solid magenta).
      { id: "route", type: "line", source: "route", filter: ["==", "$type", "LineString"], paint: { "line-color": css("--route"), "line-width": 2, "line-dasharray": [2, 2], "line-opacity": 0.8 } },
      { id: "route-points", type: "circle", source: "route", filter: ["==", "$type", "Point"], paint: { "circle-radius": 3.5, "circle-color": css("--surface"), "circle-stroke-color": css("--route"), "circle-stroke-width": 2 } },
      { id: "draft-fill", type: "fill", source: "draft", filter: ["==", "$type", "Polygon"], paint: { "fill-color": css("--selected"), "fill-opacity": 0.12 } },
      { id: "draft-line", type: "line", source: "draft", filter: ["any", ["==", "$type", "LineString"], ["==", "$type", "Polygon"]], paint: { "line-color": css("--selected"), "line-width": 2 } },
      { id: "draft-points", type: "circle", source: "draft", filter: ["==", "$type", "Point"], paint: { "circle-radius": 5, "circle-color": css("--selected"), "circle-stroke-color": css("--surface"), "circle-stroke-width": 2 } },
      // Camera footprint (what the payload sees), frame centre with its 95% accuracy circle,
      // and the last geolocated point.
      // Coverage trail: where the camera looked in the last two minutes, fading with age.
      { id: "trail", type: "fill", source: "trail", paint: { "fill-color": css("--camera"), "fill-opacity": ["*", 0.12, ["get", "fade"]] } },
      { id: "camera-fill", type: "fill", source: "camera", filter: ["==", "kind", "footprint"], paint: { "fill-color": css("--camera"), "fill-opacity": 0.1 } },
      { id: "camera-line", type: "line", source: "camera", filter: ["in", "kind", "footprint", "accuracy"], paint: { "line-color": css("--camera"), "line-width": 1.5, "line-opacity": 0.85 } },
      { id: "camera-points", type: "circle", source: "camera", filter: ["in", "kind", "center", "target", "bookmark"], paint: { "circle-radius": ["match", ["get", "kind"], "target", 6, "bookmark", 4, 3.5], "circle-color": ["match", ["get", "kind"], "center", css("--surface"), css("--camera")], "circle-stroke-color": ["match", ["get", "kind"], "center", css("--camera"), css("--surface")], "circle-stroke-width": 2 } },
      { id: "track", type: "line", source: "track", layout: { "line-cap": "round", "line-join": "round" }, paint: { "line-color": css("--route"), "line-width": 2.5, "line-opacity": 0.9 } },
    ],
  };
}

/** Footprint (when all four corners reach the ground), centre, accuracy circles, target,
 *  and the frame centres of bookmarks. */
function cameraFeatures(v: VideoState | null, target: GeoPoint | null): Feature[] {
  const out: Feature[] = [];
  for (const b of v?.bookmarks ?? []) {
    if (b.center) out.push({ type: "Feature", properties: { kind: "bookmark" }, geometry: { type: "Point", coordinates: [b.center.lon, b.center.lat] } });
  }
  const corners = v?.footprint ?? [];
  if (corners.length === 4 && corners.every((c) => c)) {
    const ring = corners.map((c) => [c![1], c![0]]);
    out.push({ type: "Feature", properties: { kind: "footprint" }, geometry: { type: "Polygon", coordinates: [[...ring, ring[0]]] } });
  }
  for (const [p, kind] of [
    [v?.center ?? null, "center"],
    [target, "target"],
  ] as const) {
    if (!p) continue;
    out.push({ type: "Feature", properties: { kind }, geometry: { type: "Point", coordinates: [p.lon, p.lat] } });
    out.push({ type: "Feature", properties: { kind: "accuracy" }, geometry: { type: "LineString", coordinates: circle(p.lat, p.lon, p.accuracy_m) } });
  }
  return out;
}

function aircraftEl(): HTMLDivElement {
  const el = document.createElement("div");
  el.className = "map-aircraft";
  el.innerHTML =
    '<svg viewBox="-16 -16 32 32" width="34" height="34" aria-hidden="true"><path d="M0,-14 L9,11 L0,6 L-9,11 Z" /></svg>';
  return el;
}

function homeEl(): HTMLDivElement {
  const el = document.createElement("div");
  el.className = "map-home";
  el.textContent = "H";
  el.title = t("Home");
  return el;
}

type Feature = GeoJSON.Feature;

function routeFeatures(items: MissionItem[] | null, home: [number, number] | null): Feature[] {
  if (!items || items.length === 0) return [];
  const nav = items.filter((i) => i.kind === "waypoint" || i.kind === "land").map((i) => [i.lon, i.lat]);
  const line = home ? [[home[1], home[0]], ...nav, [home[1], home[0]]] : nav;
  return [
    { type: "Feature", properties: {}, geometry: { type: "LineString", coordinates: line } },
    ...nav.map((c): Feature => ({ type: "Feature", properties: {}, geometry: { type: "Point", coordinates: c } })),
  ];
}

/** Rectangles of width `swath` around each completed survey line (waypoint pairs). */
function coverageFeatures(items: MissionItem[] | null, lines: number[], swath: number | null): Feature[] {
  if (!items || !swath || lines.length === 0) return [];
  const wps = items.filter((i) => i.kind === "waypoint");
  return lines.flatMap((l): Feature[] => {
    const a = wps[2 * l];
    const b = wps[2 * l + 1];
    if (!a || !b) return [];
    const k = 111_320;
    const cos = Math.cos((a.lat * Math.PI) / 180);
    const dx = (b.lon - a.lon) * k * cos;
    const dy = (b.lat - a.lat) * k;
    const len = Math.hypot(dx, dy) || 1;
    // Unit normal, scaled to half the swath, back in degrees.
    const nx = ((-dy / len) * swath) / 2;
    const ny = ((dx / len) * swath) / 2;
    const off = (p: MissionItem, s: number): [number, number] => [p.lon + (s * nx) / (k * cos), p.lat + (s * ny) / k];
    const ring = [off(a, 1), off(b, 1), off(b, -1), off(a, -1), off(a, 1)];
    return [{ type: "Feature", properties: {}, geometry: { type: "Polygon", coordinates: [ring] } }];
  });
}

function draftFeatures(d: Drawing | null): Feature[] {
  if (!d || d.points.length === 0) return [];
  const coords = d.points.map(([lat, lon]) => [lon, lat]);
  const shape: Feature[] =
    d.shape === "area" && coords.length >= 3
      ? [{ type: "Feature", properties: {}, geometry: { type: "Polygon", coordinates: [[...coords, coords[0]]] } }]
      : coords.length >= 2
        ? [{ type: "Feature", properties: {}, geometry: { type: "LineString", coordinates: coords } }]
        : [];
  return [...shape, ...coords.map((c): Feature => ({ type: "Feature", properties: {}, geometry: { type: "Point", coordinates: c } }))];
}

function poiEl(p: Poi): HTMLDivElement {
  const el = document.createElement("div");
  el.className = "map-poi";
  const dot = document.createElement("span");
  dot.className = "map-poi-dot";
  const label = document.createElement("span");
  label.className = "map-poi-label";
  label.textContent = p.name;
  el.append(dot, label);
  el.title = t("{name}, marked by {who}", { name: p.name, who: p.by });
  return el;
}

export function MapView({
  a,
  theme,
  route,
  drawing,
  pois,
  target,
  onClick,
  maps,
}: {
  a: AircraftState | null;
  theme: string;
  /** Offline map areas installed on the core; their tiles come from it. */
  maps?: MapArea[];
  route?: MissionItem[] | null;
  drawing?: Drawing | null;
  pois?: Poi[];
  /** The last point geolocated from the video. */
  target?: GeoPoint | null;
  /** Map clicks when not drawing (e.g. marking a point of interest). */
  onClick?: ((p: [number, number]) => void) | null;
}) {
  const covered = a?.mission?.progress?.lines_covered ?? [];
  const swath = a?.mission?.swath_m ?? null;
  const coverageKey = covered.join(",");
  const box = useRef<HTMLDivElement>(null);
  const map = useRef<MlMap | null>(null);
  const scale = useRef<maplibregl.ScaleControl | null>(null);
  const units = useUnitSystem();
  const plane = useRef<maplibregl.Marker | null>(null);
  const home = useRef<maplibregl.Marker | null>(null);
  const [online, setOnline] = useState(false);
  const [offline, setOffline] = useState(true);
  const areas = maps ?? NO_AREAS;
  const areasKey = areas.map((m) => `${m.area}@${m.version}`).join(",");
  const [follow, setFollow] = useState(true);
  const [ready, setReady] = useState(false);
  const centred = useRef(false);
  // The click handler reads the latest drawing without re-binding.
  const drawRef = useRef<Drawing | null>(null);
  drawRef.current = drawing ?? null;
  const clickRef = useRef<((p: [number, number]) => void) | null>(null);
  clickRef.current = onClick ?? null;
  const poiMarkers = useRef(new Map<number, maplibregl.Marker>());
  const trail = useRef<{ aircraft: number | null; entries: TrailEntry[] }>({ aircraft: null, entries: [] });

  useEffect(() => {
    if (!box.current) return;
    const m = new maplibregl.Map({
      container: box.current,
      style: style(),
      center: [38.7578, 8.9806],
      zoom: 15.5,
      attributionControl: { compact: true },
      dragRotate: false,
    });
    scale.current = new maplibregl.ScaleControl({ unit: UNIT_SYSTEMS[units].dist === "NM" ? "nautical" : "metric" });
    m.addControl(scale.current, "bottom-right");
    m.addControl(new maplibregl.NavigationControl({ showCompass: false }), "top-right");
    m.on("load", () => setReady(true));
    m.on("dragstart", () => setFollow(false));
    m.on("click", (e) => {
      if (drawRef.current?.active) drawRef.current.onAdd([e.lngLat.lat, e.lngLat.lng]);
      else clickRef.current?.([e.lngLat.lat, e.lngLat.lng]);
    });
    map.current = m;
    return () => m.remove();
    // eslint-disable-next-line react-hooks/exhaustive-deps -- the map is made once; units follow below
  }, []);

  // The scale bar follows the station's units: metres and kilometres, or nautical miles.
  useEffect(() => {
    scale.current?.setUnit(UNIT_SYSTEMS[units].dist === "NM" ? "nautical" : "metric");
  }, [units]);

  // Theme or basemap change: repaint in place (overlays and their data stay).
  useEffect(() => {
    const m = map.current;
    if (!m || !ready) return;
    // Let the new data-theme attribute apply before reading the tokens.
    requestAnimationFrame(() => {
      m.setPaintProperty("bg", "background-color", css("--map-bg"));
      m.setPaintProperty("rings", "line-color", css("--map-grid"));
      m.setPaintProperty("track", "line-color", css("--route"));
      m.setPaintProperty("route", "line-color", css("--route"));
      m.setPaintProperty("coverage", "fill-color", css("--route"));
      m.setPaintProperty("route-points", "circle-stroke-color", css("--route"));
      m.setPaintProperty("route-points", "circle-color", css("--surface"));
      m.setPaintProperty("draft-fill", "fill-color", css("--selected"));
      m.setPaintProperty("draft-line", "line-color", css("--selected"));
      m.setPaintProperty("draft-points", "circle-color", css("--selected"));
      m.setPaintProperty("draft-points", "circle-stroke-color", css("--surface"));
      m.setPaintProperty("trail", "fill-color", css("--camera"));
      m.setPaintProperty("camera-fill", "fill-color", css("--camera"));
      m.setPaintProperty("camera-line", "line-color", css("--camera"));
      m.setPaintProperty("camera-points", "circle-color", ["match", ["get", "kind"], "center", css("--surface"), css("--camera")]);
      m.setPaintProperty("camera-points", "circle-stroke-color", ["match", ["get", "kind"], "center", css("--camera"), css("--surface")]);
      m.setLayoutProperty("osm", "visibility", online ? "visible" : "none");
    });
  }, [theme, online, ready]);

  // Offline areas: one raster source and layer each, under the overlays. Tiles come from the
  // core. Installed areas change only with a core restart, so this runs once per hello. An
  // area whose version changed (an update or a rollback) is replaced, and one no longer
  // installed is removed. The version is in the tile URL, so cached tiles of another version
  // are never shown.
  const shownAreas = useRef(new Map<string, string>());
  useEffect(() => {
    const m = map.current;
    if (!m || !ready) return;
    const want = new Map(areas.map((a) => [`offline-${a.area}`, a.version]));
    for (const [id, version] of shownAreas.current) {
      if (want.get(id) === version) continue;
      if (m.getLayer(id)) m.removeLayer(id);
      if (m.getSource(id)) m.removeSource(id);
      shownAreas.current.delete(id);
    }
    for (const a of areas) {
      const id = `offline-${a.area}`;
      if (shownAreas.current.has(id)) continue;
      shownAreas.current.set(id, a.version);
      m.addSource(id, {
        type: "raster",
        tiles: [`${location.origin}/maps/${encodeURIComponent(a.area)}/{z}/{x}/{y}?v=${encodeURIComponent(a.version)}`],
        tileSize: 256,
        minzoom: a.min_zoom,
        maxzoom: a.max_zoom,
        bounds: a.bounds,
        attribution: `${a.name} ${a.version}: ${a.attribution}`,
      });
      m.addLayer({ id, type: "raster", source: id, paint: { "raster-opacity": 0.95 } }, "osm");
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- keyed by area and version
  }, [ready, areasKey]);

  useEffect(() => {
    const m = map.current;
    if (!m || !ready) return;
    for (const a of areas) if (m.getLayer(`offline-${a.area}`)) m.setLayoutProperty(`offline-${a.area}`, "visibility", offline ? "visible" : "none");
    // eslint-disable-next-line react-hooks/exhaustive-deps -- keyed by area and version
  }, [ready, offline, areasKey]);

  useEffect(() => {
    const m = map.current;
    if (!m || !ready || !a) return;
    if (a.home) {
      if (!home.current) home.current = new maplibregl.Marker({ element: homeEl() }).setLngLat([a.home.lon, a.home.lat]).addTo(m);
      home.current.setLngLat([a.home.lon, a.home.lat]);
      const rings = m.getSource("rings") as GeoJSONSource | undefined;
      rings?.setData({
        type: "FeatureCollection",
        features: RINGS_M.map((r) => ({
          type: "Feature",
          properties: { r },
          geometry: { type: "LineString", coordinates: circle(a.home!.lat, a.home!.lon, r) },
        })),
      });
    }
    const track = m.getSource("track") as GeoJSONSource | undefined;
    track?.setData({
      type: "Feature",
      properties: {},
      geometry: { type: "LineString", coordinates: a.track.map(([lat, lon]) => [lon, lat]) },
    });
    if (a.lat != null && a.lon != null) {
      if (!plane.current) plane.current = new maplibregl.Marker({ element: aircraftEl(), rotationAlignment: "map" }).setLngLat([a.lon, a.lat]).addTo(m);
      plane.current.setLngLat([a.lon, a.lat]);
      plane.current.setRotation(a.heading_deg ?? a.yaw_deg ?? 0);
      plane.current.getElement().classList.toggle("stale", a.position.stale);
      // Not while the operator zooms: a new easeTo would cancel the zoom halfway.
      if ((follow || !centred.current) && !m.isZooming()) {
        m.easeTo({ center: [a.lon, a.lat], duration: centred.current ? 250 : 0 });
        centred.current = true;
      }
    }
  }, [a, ready, follow]);

  useEffect(() => {
    const m = map.current;
    if (!m || !ready) return;
    const home: [number, number] | null = a?.home ? [a.home.lat, a.home.lon] : null;
    (m.getSource("route") as GeoJSONSource | undefined)?.setData({ type: "FeatureCollection", features: routeFeatures(route ?? null, home) });
    (m.getSource("coverage") as GeoJSONSource | undefined)?.setData({
      type: "FeatureCollection",
      features: coverageFeatures(a?.mission?.items ?? null, covered, swath),
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [route, ready, a?.home?.lat, a?.home?.lon, coverageKey, swath]);

  useEffect(() => {
    const m = map.current;
    if (!m || !ready) return;
    (m.getSource("camera") as GeoJSONSource | undefined)?.setData({ type: "FeatureCollection", features: cameraFeatures(a?.video ?? null, target ?? null) });
    // Another aircraft selected: its trail starts afresh.
    const id = a?.system_id ?? null;
    if (trail.current.aircraft !== id) trail.current = { aircraft: id, entries: [] };
    const now = Date.now();
    trail.current.entries = addFootprint(trail.current.entries, a?.video?.footprint, now);
    (m.getSource("trail") as GeoJSONSource | undefined)?.setData({ type: "FeatureCollection", features: trailFeatures(trail.current.entries, now) });
  }, [a?.video, a?.system_id, target, ready]);

  // Points of interest from every station.
  const poiKey = (pois ?? []).map((p) => p.id).join(",");
  useEffect(() => {
    const m = map.current;
    if (!m || !ready) return;
    const want = new Map((pois ?? []).map((p) => [p.id, p]));
    for (const [id, mk] of poiMarkers.current) {
      if (!want.has(id)) {
        mk.remove();
        poiMarkers.current.delete(id);
      }
    }
    for (const [id, p] of want) {
      if (!poiMarkers.current.has(id)) poiMarkers.current.set(id, new maplibregl.Marker({ element: poiEl(p), anchor: "left" }).setLngLat([p.lon, p.lat]).addTo(m));
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [poiKey, ready]);

  useEffect(() => {
    const m = map.current;
    if (!m || !ready) return;
    m.getCanvas().style.cursor = drawing?.active || onClick ? "crosshair" : "";
  }, [drawing?.active, onClick, ready]);

  useEffect(() => {
    const m = map.current;
    if (!m || !ready) return;
    (m.getSource("draft") as GeoJSONSource | undefined)?.setData({ type: "FeatureCollection", features: draftFeatures(drawing ?? null) });
    if (drawing?.active) setFollow(false);
  }, [drawing, ready]);

  return (
    <div className="map-wrap">
      <div ref={box} className="map" />
      <div className="map-tools" role="group" aria-label={t("Map options")}>
        <button className={`map-tool ${follow ? "on" : ""}`} onClick={() => setFollow((f) => !f)} aria-pressed={follow}>
          <Icon name="crosshair" size={16} /> {t("Follow aircraft")}
        </button>
        {areas.length > 0 && (
          <button
            className={`map-tool ${offline ? "on" : ""}`}
            onClick={() => setOffline((o) => !o)}
            aria-pressed={offline}
            title={t("Offline map installed on this station: {areas}", { areas: areas.map((a) => `${a.name} ${a.version}`).join(", ") })}
          >
            <Icon name="layers" size={16} /> {t("Offline map")}
          </button>
        )}
        <button
          className={`map-tool ${online ? "on" : ""}`}
          onClick={() => setOnline((o) => !o)}
          aria-pressed={online}
          title={t("Loads OpenStreetMap tiles over the internet")}
        >
          <Icon name="layers" size={16} /> {t("Online map")}
        </button>
      </div>
      {drawing?.active && (
        <div className="map-hint" role="status">
          {drawing.shape === "area" ? t("Click the map to add the corners of the area") : drawing.shape === "line" ? t("Click the map along the corridor") : t("Click the map to add points to visit")}
        </div>
      )}
      {a?.position.stale && (
        <div className="map-stale" role="status">
          <Icon name="alert" size={16} />
          {a.position.age_ms == null ? t("No position received") : t("Position is {s} s old", { s: (a.position.age_ms / 1000).toFixed(1) })}
        </div>
      )}
    </div>
  );
}
