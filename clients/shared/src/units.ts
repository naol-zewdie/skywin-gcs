// Display units (NF-07: units configurable). The core and the API stay in SI (metres, m/s):
// only what a station shows changes. Each station keeps its own choice. Where the core writes
// a value into text (confirmations, alerts, what-next), the text stays as written and the
// converted value is added after it, so the authoritative figure is never hidden.

import { useSyncExternalStore } from "react";
import { tk } from "./i18n";

export type UnitSystem = "metric" | "metric_kmh" | "aviation";
export type AltUnit = "m" | "ft";
export type SpeedUnit = "m/s" | "km/h" | "kn";
export type VSpeedUnit = "m/s" | "ft/min";

export interface UnitInfo {
  label: string;
  alt: AltUnit;
  speed: SpeedUnit;
  /** Climb and descent rate. */
  vspeed: VSpeedUnit;
  /** Long distances: km, or nautical miles. */
  dist: "km" | "NM";
}

export const UNIT_SYSTEMS: Record<UnitSystem, UnitInfo> = {
  metric: { label: tk("Metric (m, m/s, km)"), alt: "m", speed: "m/s", vspeed: "m/s", dist: "km" },
  metric_kmh: { label: tk("Metric (m, km/h, km)"), alt: "m", speed: "km/h", vspeed: "m/s", dist: "km" },
  aviation: { label: tk("Aviation (ft, kn, NM)"), alt: "ft", speed: "kn", vspeed: "ft/min", dist: "NM" },
};

const FT_PER_M = 1 / 0.3048;
const NM_M = 1852;
const KEY = "skywin.units";
const DASH = "—";

function load(): UnitSystem {
  try {
    const v = globalThis.localStorage?.getItem(KEY);
    if (v && v in UNIT_SYSTEMS) return v as UnitSystem;
  } catch {
    /* storage unavailable */
  }
  return "metric";
}

let current: UnitSystem = load();
const listeners = new Set<() => void>();

export function unitSystem(): UnitSystem {
  return current;
}

export function setUnitSystem(s: UnitSystem) {
  current = s;
  try {
    globalThis.localStorage?.setItem(KEY, s);
  } catch {
    /* the choice lasts until reload */
  }
  listeners.forEach((l) => l());
}

/** Re-render when the station changes its units. */
export function useUnitSystem(): UnitSystem {
  return useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => current,
  );
}

const missing = (v: number | null | undefined): v is null | undefined => v === null || v === undefined || Number.isNaN(v);

/** An altitude or height in metres, in this station's altitude unit (number only). */
export function altValue(m: number, sys: UnitSystem = current): number {
  return UNIT_SYSTEMS[sys].alt === "ft" ? m * FT_PER_M : m;
}

/** Back to metres, for a value the operator typed. */
export function altToMetres(v: number, sys: UnitSystem = current): number {
  return UNIT_SYSTEMS[sys].alt === "ft" ? v / FT_PER_M : v;
}

export function altUnit(sys: UnitSystem = current): AltUnit {
  return UNIT_SYSTEMS[sys].alt;
}

/** Feet are shown whole; metres keep the digits asked for. */
export function altNum(m: number | null | undefined, digits = 0, sys: UnitSystem = current): string {
  if (missing(m)) return DASH;
  return UNIT_SYSTEMS[sys].alt === "ft" ? altValue(m, sys).toFixed(0) : m.toFixed(digits);
}

export function altitude(m: number | null | undefined, digits = 0, sys: UnitSystem = current): string {
  const n = altNum(m, digits, sys);
  return n === DASH ? DASH : `${n} ${altUnit(sys)}`;
}

export function speedValue(ms: number, sys: UnitSystem = current): number {
  switch (UNIT_SYSTEMS[sys].speed) {
    case "km/h":
      return ms * 3.6;
    case "kn":
      return (ms * 3600) / NM_M;
    default:
      return ms;
  }
}

export function speedUnit(sys: UnitSystem = current): SpeedUnit {
  return UNIT_SYSTEMS[sys].speed;
}

export function speedNum(ms: number | null | undefined, digits = 1, sys: UnitSystem = current): string {
  if (missing(ms)) return DASH;
  return speedValue(ms, sys).toFixed(UNIT_SYSTEMS[sys].speed === "m/s" ? digits : Math.max(0, digits - 1));
}

export function vspeedUnit(sys: UnitSystem = current): VSpeedUnit {
  return UNIT_SYSTEMS[sys].vspeed;
}

/** Climb rate (positive up), with its sign: "+1.2" m/s, or "+240" ft/min (rounded to 10). */
export function vspeedNum(ms: number | null | undefined, digits = 1, sys: UnitSystem = current): string {
  if (missing(ms)) return DASH;
  const v = UNIT_SYSTEMS[sys].vspeed === "ft/min" ? Math.round((ms * FT_PER_M * 60) / 10) * 10 : ms;
  const s = UNIT_SYSTEMS[sys].vspeed === "ft/min" ? Math.abs(v).toFixed(0) : Math.abs(v).toFixed(digits);
  return Number(s) === 0 ? s : `${v > 0 ? "+" : "−"}${s}`;
}

/** Distances over the ground: m/km, or ft/NM. */
export function distanceIn(m: number | null | undefined, sys: UnitSystem = current): string {
  if (missing(m)) return DASH;
  if (UNIT_SYSTEMS[sys].dist === "NM") {
    return m >= NM_M / 10 ? `${(m / NM_M).toFixed(2)} NM` : `${(m * FT_PER_M).toFixed(0)} ft`;
  }
  return m >= 1000 ? `${(m / 1000).toFixed(2)} km` : `${m.toFixed(0)} m`;
}

/**
 * Core-written text keeps its SI figures; for other unit systems the converted value follows
 * in brackets: "Take off to 15 m" → "Take off to 15 m (49 ft)".
 */
export function annotateSI(text: string, sys: UnitSystem = current): string {
  const u = UNIT_SYSTEMS[sys];
  if (u.alt === "m" && u.speed === "m/s") return text;
  return text.replace(/(-?\d+(?:\.\d+)?)\s?(m\/s|km|m)(?![\w/²³])/g, (whole, n: string, unit: string) => {
    const v = Number(n);
    if (unit === "m/s") return u.speed === "m/s" ? whole : `${whole} (${speedValue(v, sys).toFixed(0)} ${u.speed})`;
    if (unit === "km") return u.dist === "km" ? whole : `${whole} (${((v * 1000) / NM_M).toFixed(1)} NM)`;
    return u.alt === "m" ? whole : `${whole} (${altValue(v, sys).toFixed(0)} ft)`;
  });
}
