import { describe, expect, it } from "vitest";
import { altitude, altToMetres, annotateSI, distanceIn, speedNum, altNum, vspeedNum, vspeedUnit } from "./units";

describe("display units", () => {
  it("leaves metric alone", () => {
    expect(altitude(15.26, 1, "metric")).toBe("15.3 m");
    expect(speedNum(5, 1, "metric")).toBe("5.0");
    expect(distanceIn(950, "metric")).toBe("950 m");
    expect(distanceIn(1500, "metric")).toBe("1.50 km");
  });
  it("converts for aviation units", () => {
    expect(altitude(30.48, 1, "aviation")).toBe("100 ft");
    expect(speedNum(10, 1, "aviation")).toBe("19");
    expect(speedNum(10, 1, "metric_kmh")).toBe("36");
    expect(distanceIn(1852, "aviation")).toBe("1.00 NM");
    expect(distanceIn(100, "aviation")).toBe("328 ft");
  });
  it("shows climb rate in m/s or ft/min, with its sign", () => {
    expect(vspeedNum(1.5, 1, "metric")).toBe("+1.5");
    expect(vspeedNum(-2, 1, "metric_kmh")).toBe("−2.0");
    expect(vspeedUnit("metric_kmh")).toBe("m/s");
    expect(vspeedUnit("aviation")).toBe("ft/min");
    expect(vspeedNum(1.016, 1, "aviation")).toBe("+200");
    expect(vspeedNum(-5.08, 1, "aviation")).toBe("−1000");
    expect(vspeedNum(0, 1, "aviation")).toBe("0");
    expect(vspeedNum(null, 1, "aviation")).toBe("—");
  });
  it("keeps unknown unknown, never 0", () => {
    expect(altitude(null, 0, "aviation")).toBe("—");
    expect(altNum(undefined, 0, "aviation")).toBe("—");
    expect(speedNum(Number.NaN, 1, "metric_kmh")).toBe("—");
    expect(distanceIn(null, "aviation")).toBe("—");
  });
  it("turns typed feet back into metres", () => {
    expect(altToMetres(100, "aviation")).toBeCloseTo(30.48, 5);
    expect(altToMetres(20, "metric")).toBe(20);
  });
  it("adds converted values to core text without changing it", () => {
    expect(annotateSI("Take off to 15 m above home", "metric")).toBe("Take off to 15 m above home");
    expect(annotateSI("Take off to 15 m above home", "aviation")).toBe("Take off to 15 m (49 ft) above home");
    expect(annotateSI("descend at 1.5 m/s, 2.4 km out", "aviation")).toBe("descend at 1.5 m/s (3 kn), 2.4 km (1.3 NM) out");
    expect(annotateSI("climb 3 m/s", "metric_kmh")).toBe("climb 3 m/s (11 km/h)");
    // Not units: minutes, mAh, m², words.
    expect(annotateSI("3 min, 5000 mAh, 20 m² and 4 more", "aviation")).toBe("3 min, 5000 mAh, 20 m² and 4 more");
  });
});
