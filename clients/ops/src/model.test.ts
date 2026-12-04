import { describe, expect, it } from "vitest";
import type { AuditRow, FleetEntry, StationInfo } from "./api";
import { ago, liveState, auditSummary, duration, flightlensLine, stateCounts, stationQuiet, utc, versionState } from "./model";

const H = 3_600_000;

describe("versionState", () => {
  it("flags stations older than the server", () => {
    expect(versionState("0.3.0", "0.4.0")).toBe("outdated");
    expect(versionState("0.4.0", "0.4.1")).toBe("outdated");
    expect(versionState("0.4.1", "0.4.1")).toBe("current");
    expect(versionState("1.0.0", "0.4.1")).toBe("current");
  });
  it("never calls an unknown version current", () => {
    expect(versionState(null, "0.4.0")).toBe("unknown");
    expect(versionState("dev", "0.4.0")).toBe("unknown");
  });
});

describe("times", () => {
  it("says never for unknown", () => {
    expect(ago(null, 0)).toBe("never");
    expect(utc(null)).toBe("—");
    expect(duration(null)).toBe("—");
  });
  it("formats ages and durations", () => {
    expect(ago(0, 30_000)).toBe("just now");
    expect(ago(0, 5 * 60_000)).toBe("5 min ago");
    expect(ago(0, 3 * H)).toBe("3 h ago");
    expect(ago(0, 72 * H)).toBe("3 days ago");
    expect(duration(45)).toBe("45 s");
    expect(duration(30 * 60)).toBe("30 min");
    expect(duration(72 * 60)).toBe("1 h 12 min");
    expect(utc(Date.UTC(2026, 11, 1, 14, 3))).toBe("2026-12-01 14:03 UTC");
  });
});

describe("stations", () => {
  const st = (last: number | null): StationInfo => ({
    name: "s",
    created_utc_ms: 0,
    last_seen_utc_ms: last,
    audit_entries: 0,
    records: 0,
    version: null,
    last_audit_utc_ms: null,
  });
  it("a station never heard from, or silent for a day, is quiet", () => {
    expect(stationQuiet(st(null), 0)).toBe(true);
    expect(stationQuiet(st(0), 25 * H)).toBe(true);
    expect(stationQuiet(st(0), 2 * H)).toBe(false);
  });
});

describe("fleet", () => {
  it("counts states worst first", () => {
    const a = (state: FleetEntry["state"]) => ({ state }) as FleetEntry;
    expect(stateCounts([a("ready"), a("check_required"), a("ready")])).toEqual([
      { state: "check_required", n: 1 },
      { state: "in_maintenance", n: 0 },
      { state: "ready", n: 2 },
    ]);
  });
});

describe("flightlensLine", () => {
  it("says nothing when nothing waits", () => {
    expect(flightlensLine(null)).toBeNull();
    expect(flightlensLine({ configured: true, waiting: 0, last_error: null })).toBeNull();
  });
  it("warns when logs wait and the server cannot send them", () => {
    expect(flightlensLine({ configured: false, waiting: 2, last_error: null })).toMatchObject({ warn: true });
    expect(flightlensLine({ configured: true, waiting: 1, last_error: "FlightLens not reachable" })?.text).toBe("1 flight log waits for FlightLens: FlightLens not reachable");
    expect(flightlensLine({ configured: true, waiting: 3, last_error: null })).toEqual({ text: "3 flight logs wait for FlightLens analysis.", warn: false });
  });
});

describe("auditSummary", () => {
  const e = (kind: string, detail: Record<string, unknown>) =>
    ({ kind, detail, seq: 0, t_utc_ms: 0, core_version: "", actor: { username: "u", roles: "", station: "" }, aircraft: null, prev_hash: "", hash: "" }) as AuditRow;
  it("reads commands, maintenance and anything else", () => {
    expect(auditSummary(e("command", { request: "takeoff", result: "not_permitted", detail: "no authority", tier: 2 }))).toBe("takeoff · not permitted · no authority");
    expect(auditSummary(e("maintenance_status", { aircraft: "SW-01", in_maintenance: true, note: "motor noisy" }))).toBe("SW-01 out of service · motor noisy");
    expect(auditSummary(e("maintenance_done", { aircraft: "SW-01", item: "airframe_inspection", note: null }))).toBe("SW-01 · airframe inspection");
    expect(auditSummary(e("login", { station: "pilot-1", nested: { x: 1 } }))).toBe("station: pilot-1");
  });
});

describe("live", () => {
  it("is live only while connected with a fresh snapshot", () => {
    expect(liveState({ connected: true, age_ms: 900 })).toBe("live");
    expect(liveState({ connected: true, age_ms: 12_000 })).toBe("stale");
    expect(liveState({ connected: true, age_ms: null })).toBe("stale");
    expect(liveState({ connected: false, age_ms: 900 })).toBe("offline");
  });
});
