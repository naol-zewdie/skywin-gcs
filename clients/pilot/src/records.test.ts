import { describe, expect, it } from "vitest";
import type { OpsSyncStatus } from "@skywin/shared";
import { opsLine } from "./Records";

const base: OpsSyncStatus = { url: "https://ops:8720", reachable: true, pending_records: 0, audit_behind: 0, last_ok_utc_ms: 1000, last_error: null };

describe("operations server line", () => {
  it("says up to date only when nothing waits", () => {
    expect(opsLine(base, 2000)).toEqual({ tone: "ok", text: "Operations server: up to date" });
    expect(opsLine({ ...base, pending_records: 2 }, 2000).text).toBe("Operations server: sending 2 records…");
    expect(opsLine({ ...base, audit_behind: null }, 2000).tone).toBe("dim");
    expect(opsLine({ ...base, audit_behind: 5 }, 2000).tone).toBe("dim");
  });
  it("never shows an unknown state as fine", () => {
    expect(opsLine({ ...base, reachable: null }, 2000).tone).toBe("dim");
  });
  it("says what waits when the server is away, and that it will catch up", () => {
    const l = opsLine({ ...base, reachable: false, pending_records: 1, last_ok_utc_ms: 1000 }, 301_000);
    expect(l.tone).toBe("warn");
    expect(l.text).toContain("1 record waiting");
    expect(l.text).toContain("sent automatically");
    expect(l.text).toContain("last sync 5 min ago");
  });
  it("surfaces refusals", () => {
    expect(opsLine({ ...base, last_error: "record R1 differs" }, 2000)).toEqual({ tone: "warn", text: "Operations server refused something: record R1 differs" });
  });
});
