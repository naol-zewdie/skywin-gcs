import { describe, expect, it } from "vitest";
import { addFootprint, trailFeatures, TRAIL_EVERY_MS, TRAIL_KEEP_MS, type TrailEntry } from "./trail";

const fp: [number, number][] = [
  [9.01, 38.0],
  [9.01, 38.01],
  [9.0, 38.01],
  [9.0, 38.0],
];

describe("coverage trail", () => {
  it("keeps one complete footprint per interval, as [lon, lat]", () => {
    let t: TrailEntry[] = [];
    t = addFootprint(t, fp, 0);
    expect(t).toHaveLength(1);
    expect(t[0].ring[0]).toEqual([38.0, 9.01]);
    const same = addFootprint(t, fp, TRAIL_EVERY_MS - 1);
    expect(same).toBe(t);
    t = addFootprint(t, fp, TRAIL_EVERY_MS);
    expect(t).toHaveLength(2);
  });

  it("skips footprints with a corner off the ground, and no video", () => {
    const t = addFootprint([], [fp[0], fp[1], null, fp[3]], 0);
    expect(t).toHaveLength(0);
    expect(addFootprint([], null, 0)).toHaveLength(0);
  });

  it("drops entries past the age limit and fades the rest", () => {
    let t: TrailEntry[] = [];
    for (let at = 0; at <= TRAIL_KEEP_MS + 10_000; at += TRAIL_EVERY_MS) t = addFootprint(t, fp, at);
    const now = TRAIL_KEEP_MS + 10_000;
    expect(t[0].at).toBeGreaterThanOrEqual(now - TRAIL_KEEP_MS);
    const f = trailFeatures(t, now);
    expect(f[f.length - 1].properties?.fade).toBe(1);
    expect(f[0].properties?.fade).toBeCloseTo(0, 1);
    // Video gone: the trail empties once everything is too old.
    expect(addFootprint(t, null, now + TRAIL_KEEP_MS + 1)).toEqual([]);
  });
});
