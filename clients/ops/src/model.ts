// Pure helpers for the operations pages: counts, ages, version checks and audit summaries.
// Unknown stays unknown ("—", "never"), never shown as fine.

import type { FleetState } from "@skywin/shared";
import { DASH } from "@skywin/shared/src/format";
import { t, tk } from "@skywin/shared/src/i18n";
import type { AuditRow, FleetEntry, FlightLensStatus, StationInfo } from "./api";

export const STATE_LABEL: Record<FleetState, string> = {
  ready: tk("Ready"),
  check_required: tk("Check required"),
  in_maintenance: tk("In maintenance"),
  flying: tk("Flying"),
};

export const VERDICT_LABEL: Record<string, string> = {
  healthy: tk("Healthy"),
  attention: tk("Attention"),
  problem: tk("Problem"),
  insufficient_data: tk("Not enough data"),
};

export const OUTCOME_LABEL: Record<string, string> = { completed: tk("Completed"), partial: tk("Partial"), aborted: tk("Aborted") };

/** Aircraft per state, in the order the summary shows them (worst first). */
export function stateCounts(aircraft: FleetEntry[]): { state: FleetState; n: number }[] {
  const order: FleetState[] = ["check_required", "in_maintenance", "ready"];
  return order.map((state) => ({ state, n: aircraft.filter((a) => a.state === state).length }));
}

/** "just now", "4 min ago", "3 h ago", "2 days ago", or "never". */
export function ago(at: number | null | undefined, now: number): string {
  if (at === null || at === undefined) return t("never");
  const s = Math.max(0, (now - at) / 1000);
  if (s < 60) return t("just now");
  if (s < 3600) return t("{n} min ago", { n: Math.round(s / 60) });
  if (s < 48 * 3600) return t("{n} h ago", { n: Math.round(s / 3600) });
  return t("{n} days ago", { n: Math.round(s / 86400) });
}

/** "2026-12-01 14:03 UTC". Operations work in UTC, like the audit log. */
export function utc(t: number | null | undefined): string {
  if (t === null || t === undefined) return DASH;
  const d = new Date(t);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getUTCFullYear()}-${p(d.getUTCMonth() + 1)}-${p(d.getUTCDate())} ${p(d.getUTCHours())}:${p(d.getUTCMinutes())} UTC`;
}

/** "1 h 12 min", "8 min", "45 s". */
export function duration(s: number | null | undefined): string {
  if (s === null || s === undefined) return DASH;
  if (s < 60) return `${Math.round(s)} s`;
  const m = Math.round(s / 60);
  return m < 60 ? `${m} min` : `${Math.floor(m / 60)} h ${m % 60} min`;
}

export function bytes(n: number | null | undefined): string {
  if (n === null || n === undefined) return DASH;
  if (n < 1024) return `${n} B`;
  if (n < 1 << 20) return `${(n / 1024).toFixed(0)} KB`;
  return `${(n / (1 << 20)).toFixed(1)} MB`;
}

function parts(v: string): number[] | null {
  const m = /^(\d+)\.(\d+)\.(\d+)/.exec(v.trim());
  return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : null;
}

/**
 * How a station's software compares with the server's: "current", "outdated", or "unknown"
 * (never reported, or not a version we can read). Newer than the server counts as current.
 */
export function versionState(station: string | null, server: string | null): "current" | "outdated" | "unknown" {
  if (!station || !server) return "unknown";
  const a = parts(station);
  const b = parts(server);
  if (!a || !b) return "unknown";
  for (let i = 0; i < 3; i++) {
    if (a[i] !== b[i]) return a[i] < b[i] ? "outdated" : "current";
  }
  return "current";
}

/**
 * One line on FlightLens analysis for the records page, or null when there is nothing to say.
 * Logs waiting with no FlightLens on the server is said plainly, never hidden.
 */
export function flightlensLine(s: FlightLensStatus | null): { text: string; warn: boolean } | null {
  if (!s) return null;
  if (s.waiting === 0) return null;
  const n = s.waiting;
  if (!s.configured)
    return {
      text:
        n === 1
          ? t("1 flight log waits for FlightLens. FlightLens is not set up on this server, so only stations that reach it themselves get verdicts.")
          : t("{n} flight logs wait for FlightLens. FlightLens is not set up on this server, so only stations that reach it themselves get verdicts.", { n }),
      warn: true,
    };
  if (s.last_error)
    return { text: n === 1 ? t("1 flight log waits for FlightLens: {error}", { error: s.last_error }) : t("{n} flight logs wait for FlightLens: {error}", { n, error: s.last_error }), warn: true };
  return { text: n === 1 ? t("1 flight log waits for FlightLens analysis.") : t("{n} flight logs wait for FlightLens analysis.", { n }), warn: false };
}

/** A station the server has not heard from for a day may be off, offline or misconfigured. */
export const QUIET_MS = 24 * 3600 * 1000;

export function stationQuiet(s: StationInfo, now: number): boolean {
  return s.last_seen_utc_ms === null || now - s.last_seen_utc_ms > QUIET_MS;
}

const KIND_LABEL: Record<string, string> = {
  core_start: tk("Core started"),
  login: tk("Signed in"),
  login_failed: tk("Sign-in refused"),
  logout: tk("Signed out"),
  command: tk("Command"),
  authority: tk("Authority"),
  alert_ack: tk("Alert acknowledged"),
  maintenance_done: tk("Maintenance done"),
  maintenance_status: tk("Service status"),
  poi: tk("Point marked"),
  poi_removed: tk("Point removed"),
  payload: tk("Payload command"),
};

export function kindLabel(kind: string): string {
  return KIND_LABEL[kind] ? t(KIND_LABEL[kind]) : kind.replace(/_/g, " ").replace(/^./, (c) => c.toUpperCase());
}

/** One line for an audit entry's detail, readable without opening the JSON. */
export function auditSummary(e: AuditRow): string {
  const d = (e.detail ?? {}) as Record<string, unknown>;
  const s = (k: string) => (typeof d[k] === "string" ? (d[k] as string) : null);
  switch (e.kind) {
    case "maintenance_done":
      return [s("aircraft"), s("item")?.replace(/_/g, " "), s("note")].filter(Boolean).join(" · ");
    case "maintenance_status":
      return `${(d.in_maintenance ? t("{aircraft} out of service", { aircraft: s("aircraft") ?? "?" }) : t("{aircraft} back in service", { aircraft: s("aircraft") ?? "?" }))}${s("note") ? ` · ${s("note")}` : ""}`;
    case "command":
    case "authority":
    case "payload":
      // { request, params, tier, reason, result, detail } from the command gate.
      return [s("request"), s("result")?.replace(/_/g, " "), s("detail"), s("reason")].filter(Boolean).join(" · ");
    default: {
      const flat = Object.entries(d)
        .filter(([, v]) => v !== null && typeof v !== "object")
        .map(([k, v]) => `${k.replace(/_/g, " ")}: ${v}`);
      return flat.join(" · ");
    }
  }
}

/** A station's live feed older than this is shown as stale. */
export const LIVE_STALE_MS = 5000;

export type LiveState = "live" | "stale" | "offline";
export const LIVE_LABEL: Record<LiveState, string> = { live: tk("Live"), stale: tk("No update"), offline: tk("Offline") };

/** Live while connected with a fresh snapshot; offline when the upload has closed. */
export function liveState(s: { connected: boolean; age_ms: number | null }): LiveState {
  if (!s.connected) return "offline";
  return s.age_ms != null && s.age_ms <= LIVE_STALE_MS ? "live" : "stale";
}
