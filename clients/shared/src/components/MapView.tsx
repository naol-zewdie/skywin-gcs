// Map: aircraft, heading, track, home and range rings. Works with no network: the default
// basemap is a plain themed canvas; the online OpenStreetMap layer is opt-in. Offline tile
// packages (PMTiles) arrive with the offline map pipeline in phase 3.

import { useEffect, useRef, useState } from "react";
import maplibregl, { type GeoJSONSource, type Map as MlMap, type StyleSpecification } from "maplibre-gl";
import "maplibre-gl/dist/maplibre-gl.css";
import type { AircraftState } from "../schema/AircraftState";
import { Icon } from "./Icon";

const RINGS_M = [100, 250, 500, 1000];

function css(name: string): string {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim() || "#888";
}

function circle(lat: number, lon: number, r: number): [number, number][] {
  const pts: [number, number][] = [];
  for (let i = 0; i <= 72; i++) {
    const t = (i / 72) * 2 * Math.PI;
    const dLat = (r * Math.cos(t)) / 111_320;
    const dLon = (r * Math.sin(t)) / (111_320 * Math.cos((lat * Math.PI) / 180));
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
    },
    layers: [
      { id: "bg", type: "background", paint: { "background-color": css("--map-bg") } },
      // Hidden by default: tiles are only requested once the layer is visible.
      { id: "osm", type: "raster", source: "osm", layout: { visibility: "none" }, paint: { "raster-opacity": 0.9 } },
      { id: "rings", type: "line", source: "rings", paint: { "line-color": css("--map-grid"), "line-width": 1, "line-dasharray": [3, 3] } },
      { id: "track", type: "line", source: "track", layout: { "line-cap": "round", "line-join": "round" }, paint: { "line-color": css("--route"), "line-width": 2.5, "line-opacity": 0.9 } },
    ],
  };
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
  el.title = "Home";
  return el;
}

export function MapView({ a, theme }: { a: AircraftState | null; theme: string }) {
  const box = useRef<HTMLDivElement>(null);
  const map = useRef<MlMap | null>(null);
  const plane = useRef<maplibregl.Marker | null>(null);
  const home = useRef<maplibregl.Marker | null>(null);
  const [online, setOnline] = useState(false);
  const [follow, setFollow] = useState(true);
  const [ready, setReady] = useState(false);
  const centred = useRef(false);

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
    m.addControl(new maplibregl.ScaleControl({ unit: "metric" }), "bottom-right");
    m.addControl(new maplibregl.NavigationControl({ showCompass: false }), "top-right");
    m.on("load", () => setReady(true));
    m.on("dragstart", () => setFollow(false));
    map.current = m;
    return () => m.remove();
  }, []);

  // Theme or basemap change: repaint in place (overlays and their data stay).
  useEffect(() => {
    const m = map.current;
    if (!m || !ready) return;
    // Let the new data-theme attribute apply before reading the tokens.
    requestAnimationFrame(() => {
      m.setPaintProperty("bg", "background-color", css("--map-bg"));
      m.setPaintProperty("rings", "line-color", css("--map-grid"));
      m.setPaintProperty("track", "line-color", css("--route"));
      m.setLayoutProperty("osm", "visibility", online ? "visible" : "none");
    });
  }, [theme, online, ready]);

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
      if (follow || !centred.current) {
        m.easeTo({ center: [a.lon, a.lat], duration: centred.current ? 250 : 0 });
        centred.current = true;
      }
    }
  }, [a, ready, follow]);

  return (
    <div className="map-wrap">
      <div ref={box} className="map" />
      <div className="map-tools" role="group" aria-label="Map options">
        <button className={`map-tool ${follow ? "on" : ""}`} onClick={() => setFollow((f) => !f)} aria-pressed={follow}>
          <Icon name="crosshair" size={16} /> Follow aircraft
        </button>
        <button
          className={`map-tool ${online ? "on" : ""}`}
          onClick={() => setOnline((o) => !o)}
          aria-pressed={online}
          title="Loads OpenStreetMap tiles over the internet"
        >
          <Icon name="layers" size={16} /> Online map
        </button>
      </div>
      {a?.position.stale && (
        <div className="map-stale" role="status">
          <Icon name="alert" size={16} />
          {a.position.age_ms == null ? "No position received" : `Position is ${(a.position.age_ms / 1000).toFixed(1)} s old`}
        </div>
      )}
    </div>
  );
}
