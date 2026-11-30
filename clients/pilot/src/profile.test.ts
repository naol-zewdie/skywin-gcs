import { describe, expect, it } from "vitest";
import { effectiveProfile } from "./profile";

describe("station profiles", () => {
  it("gives the chosen layout when the role allows it", () => {
    expect(effectiveProfile("pilot", ["pilot"])).toBe("pilot");
    expect(effectiveProfile("payload", ["payload"])).toBe("payload");
    expect(effectiveProfile("commander", ["commander"])).toBe("commander");
  });
  it("lets commanders use the pilot and payload layouts", () => {
    expect(effectiveProfile("pilot", ["commander"])).toBe("pilot");
    expect(effectiveProfile("payload", ["commander"])).toBe("payload");
  });
  it("falls back to the read-only viewer without the role", () => {
    expect(effectiveProfile("pilot", ["observer"])).toBe("viewer");
    expect(effectiveProfile("commander", ["pilot"])).toBe("viewer");
    expect(effectiveProfile("payload", ["pilot"])).toBe("viewer");
    expect(effectiveProfile("viewer", ["commander"])).toBe("viewer");
  });
});
