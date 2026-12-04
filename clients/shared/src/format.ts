// Formatting rules shared by every station. Unknown stays unknown ("—"), stale values keep
// their last value but are greyed with their age (safety principle 3).

import type { Freshness } from "./schema/Freshness";
import type { FlightMode } from "./schema/FlightMode";
import type { Alert } from "./schema/Alert";
import { distanceIn } from "./units";
import { t, tk } from "./i18n";

export const DASH = "—";

export function num(v: number | null | undefined, digits = 0, unit = ""): string {
  if (v === null || v === undefined || Number.isNaN(v)) return DASH;
  const s = v.toFixed(digits);
  return unit ? `${s} ${unit}` : s;
}

/** "0.4 s", "12 s", "3 min", or "never". */
export function age(ms: number | null | undefined): string {
  if (ms === null || ms === undefined) return t("never");
  if (ms < 10_000) return `${(ms / 1000).toFixed(1)} s`;
  if (ms < 120_000) return `${Math.round(ms / 1000)} s`;
  return t("{n} min", { n: Math.round(ms / 60_000) });
}

export function isStale(f: Freshness | null | undefined): boolean {
  return !f || f.stale;
}

export function staleTitle(f: Freshness | null | undefined, what: string): string | undefined {
  if (!f) return t("{what}: not received", { what });
  if (!f.stale) return undefined;
  return f.age_ms === null ? t("{what}: never received", { what }) : t("{what}: last update {age} ago", { what, age: age(f.age_ms) });
}

/** A distance over the ground, in this station's units. */
export function distance(m: number | null | undefined): string {
  return distanceIn(m);
}

export function heading(deg: number | null | undefined): string {
  if (deg === null || deg === undefined) return DASH;
  const d = ((deg % 360) + 360) % 360;
  return `${d.toFixed(0).padStart(3, "0")}°`;
}

const MODE_LABELS: Record<FlightMode, string> = {
  manual: tk("Manual"),
  stabilized: tk("Stabilized"),
  acro: tk("Acro"),
  altitude: tk("Altitude"),
  position: tk("Position"),
  offboard: tk("Offboard"),
  ready: tk("Ready"),
  takeoff: tk("Takeoff"),
  hold: tk("Hold"),
  mission: tk("Mission"),
  return: tk("Return"),
  land: tk("Land"),
  termination: tk("Termination"),
  unknown: tk("Unknown"),
};

export function modeLabel(m: FlightMode | null | undefined): string {
  return m ? t(MODE_LABELS[m]) : DASH;
}

/** Modes a pilot may select directly (others are reached through commands). */
export const SELECTABLE_MODES: FlightMode[] = ["position", "altitude", "hold", "mission", "return", "land"];

/** Time on station (MD-03): whole minutes, or "return now" at 0. */
export function stationTime(s: number | null | undefined): string {
  if (s == null) return DASH;
  if (s < 30) return t("return now");
  if (s < 90) return t("{n} min", { n: 1 });
  return t("{n} min", { n: Math.floor(s / 60) });
}

export function utcClock(ms: number): string {
  const d = new Date(ms);
  return `${d.toISOString().slice(11, 19)}Z`;
}

export const LEVEL_NAME: Record<number, string> = { 1: tk("Critical"), 2: tk("Warning"), 3: tk("Caution"), 4: tk("Info") };

/** Banner choice (UI-01): a higher level always displaces lower ones from view. */
export function bannerAlerts(alerts: Alert[]): { top: Alert | null; more: number } {
  const banner = alerts.filter((a) => a.level <= 2 && (a.active || !a.acknowledged));
  if (banner.length === 0) return { top: null, more: 0 };
  const best = Math.min(...banner.map((a) => a.level));
  const same = banner
    .filter((a) => a.level === best)
    .sort((a, b) => Number(a.acknowledged) - Number(b.acknowledged) || b.last_utc_ms - a.last_utc_ms);
  return { top: same[0], more: banner.length - 1 };
}

/** Which tone should play: repeating for unacknowledged critical, once for a new warning. */
export function toneFor(alerts: Alert[], heard: Set<number>): "critical" | "warning" | null {
  if (alerts.some((a) => a.level === 1 && !a.acknowledged)) return "critical";
  if (alerts.some((a) => a.level === 2 && !a.acknowledged && !heard.has(a.id * 1000 + a.count))) return "warning";
  return null;
}
