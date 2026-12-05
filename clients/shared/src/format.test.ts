import { describe, expect, it } from "vitest";
import type { Alert } from "./schema/Alert";
import { age, bannerAlerts, distance, heading, num, stationTime, staleTitle, toneFor } from "./format";

function alert(id: number, level: number, over: Partial<Alert> = {}): Alert {
  return {
    id, key: `k${id}`, level, aircraft: 1, title: `a${id}`, action: "do", title_tr: { tpl: `a${id}`, vars: {} }, action_tr: { tpl: "do", vars: {} }, raw: null, count: 1,
    first_utc_ms: id, last_utc_ms: id, active: true, acknowledged: false, acknowledged_by: null, ...over,
  };
}

describe("formatting", () => {
  it("unknown is a dash, never zero", () => {
    expect(num(null, 1, "m")).toBe("—");
    expect(num(undefined)).toBe("—");
    expect(num(Number.NaN)).toBe("—");
    expect(num(0, 1, "m")).toBe("0.0 m");
  });
  it("ages and distances", () => {
    expect(age(null)).toBe("never");
    expect(age(2340)).toBe("2.3 s");
    expect(age(45_000)).toBe("45 s");
    expect(distance(950)).toBe("950 m");
    expect(distance(1234)).toBe("1.23 km");
    expect(heading(-10)).toBe("350°");
    expect(heading(5)).toBe("005°");
  });
  it("stale titles say how old", () => {
    expect(staleTitle({ age_ms: 4200, stale: true }, "Position")).toBe("Position: last update 4.2 s ago");
    expect(staleTitle({ age_ms: null, stale: true }, "GPS")).toBe("GPS: never received");
    expect(staleTitle({ age_ms: 10, stale: false }, "GPS")).toBeUndefined();
  });
});

describe("banner", () => {
  it("critical displaces warnings, and cautions never take the banner", () => {
    const { top, more } = bannerAlerts([alert(1, 2), alert(2, 1), alert(3, 3)]);
    expect(top?.id).toBe(2);
    expect(more).toBe(1);
    expect(bannerAlerts([alert(3, 3)]).top).toBeNull();
  });
  it("unacknowledged first within a level", () => {
    const { top } = bannerAlerts([alert(1, 1, { acknowledged: true, last_utc_ms: 99 }), alert(2, 1, { last_utc_ms: 5 })]);
    expect(top?.id).toBe(2);
  });
  it("acknowledged and cleared alerts leave the banner", () => {
    expect(bannerAlerts([alert(1, 1, { acknowledged: true, active: false })]).top).toBeNull();
  });
});

describe("tones", () => {
  it("critical repeats until acknowledged; warnings sound once", () => {
    expect(toneFor([alert(1, 1)], new Set())).toBe("critical");
    expect(toneFor([alert(1, 1, { acknowledged: true })], new Set())).toBeNull();
    expect(toneFor([alert(2, 2)], new Set())).toBe("warning");
    expect(toneFor([alert(2, 2)], new Set([2001]))).toBeNull();
    expect(toneFor([alert(3, 3)], new Set())).toBeNull();
  });

  it("shows time on station in whole minutes", () => {
    expect(stationTime(null)).toBe("—");
    expect(stationTime(0)).toBe("return now");
    expect(stationTime(75)).toBe("1 min");
    expect(stationTime(1608)).toBe("26 min");
  });
});
