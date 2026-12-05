import { describe, expect, it } from "vitest";
import type { SigningState } from "@skywin/shared";
import { signingStatus } from "./signing";

const base: SigningState = { key_id: "a1b2c3d4e5f60718", pending_key_id: null, valid: 50, invalid: 0, unsigned: 0, enforce: 2 };

describe("signing status", () => {
  it("is unknown when the station does not sign", () => {
    expect(signingStatus(null).text).toBe("Not signing");
  });
  it("says signed and enforced when all is well", () => {
    const s = signingStatus(base);
    expect([s.tone, s.icon, s.text]).toEqual(["ok", "lock", "Signed"]);
    expect(s.detail).toContain("enforced on every link");
  });
  it("flags a mismatch before anything else", () => {
    expect(signingStatus({ ...base, invalid: 3 }).text).toBe("Signature mismatch");
  });
  it("flags an aircraft that sends unsigned frames with a key held", () => {
    expect(signingStatus({ ...base, valid: 0, unsigned: 20 }).text).toBe("Aircraft not signing");
  });
  it("is a caution without a key, or when the aircraft does not enforce", () => {
    expect(signingStatus({ ...base, key_id: null }).tone).toBe("caution");
    expect(signingStatus({ ...base, enforce: 0 }).text).toBe("Signed, not enforced");
  });
  it("never reads unknown enforcement as off", () => {
    const s = signingStatus({ ...base, enforce: null });
    expect(s.text).toBe("Signed");
    expect(s.detail).toContain("not yet read");
  });
  it("mentions a pending key", () => {
    const s = signingStatus({ ...base, pending_key_id: "ffff" });
    expect(s.tone).toBe("caution");
    expect(s.detail).toContain("ffff");
  });
});
