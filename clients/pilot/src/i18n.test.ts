// NF-07: every string the station wraps for translation has an Amharic entry, and every
// placeholder in the English survives in the Amharic (a lost {value} would hide data).

import { describe, expect, it } from "vitest";
import { AM } from "../../shared/src/i18n-am";
import { t, tr } from "../../shared/src/i18n";
import { CORE_TEXTS, DATA_TEXTS } from "../../shared/src/schema/CoreTexts";

// The station's and the operations pages' sources as text (Vite reads them at test time).
const FILES: Record<string, string> = {
  ...import.meta.glob(["./**/*.{ts,tsx}", "!./**/*.test.ts"], { query: "?raw", import: "default", eager: true }),
  ...import.meta.glob(["../../ops/src/**/*.{ts,tsx}", "!../../ops/src/**/*.test.ts"], { query: "?raw", import: "default", eager: true }),
  ...import.meta.glob(["../../shared/src/**/*.{ts,tsx}", "!../../shared/src/**/*.test.ts", "!../../shared/src/schema/**", "!../../shared/src/i18n-am.ts"], {
    query: "?raw",
    import: "default",
    eager: true,
  }),
};

function wrappedKeys(): Map<string, string> {
  const keys = new Map<string, string>();
  for (const [f, text] of Object.entries(FILES)) {
    for (const m of text.matchAll(/\btk?\("((?:[^"\\]|\\.)*)"/g)) keys.set(m[1], f);
  }
  return keys;
}

const placeholders = (s: string) => [...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort();

describe("Amharic catalogue", () => {
  const keys = wrappedKeys();
  it("finds the wrapped strings", () => {
    expect(keys.size).toBeGreaterThan(300);
  });
  it("has every text the core writes", () => {
    const missing = CORE_TEXTS.filter((k) => !(k in AM));
    expect(missing).toEqual([]);
  });
  it("has every operator text in the procedures, templates and maintenance rules", () => {
    const missing = DATA_TEXTS.filter((k) => !(k in AM));
    expect(missing).toEqual([]);
  });
  it("has every wrapped string", () => {
    const missing = [...keys.keys()].filter((k) => !(k in AM));
    expect(missing).toEqual([]);
  });
  it("keeps every placeholder", () => {
    const broken = Object.entries(AM).filter(([en, am]) => placeholders(en).join() !== placeholders(am).join());
    expect(broken).toEqual([]);
  });
  it("has no entries left from removed strings", () => {
    const stale = Object.keys(AM).filter((k) => !keys.has(k) && !CORE_TEXTS.includes(k) && !DATA_TEXTS.includes(k));
    expect(stale).toEqual([]);
  });
  it("translates and fills placeholders", () => {
    expect(t("Take off to {alt}", { alt: "20 m" }, "en")).toBe("Take off to 20 m");
    expect(t("Take off to {alt}", { alt: "20 m" }, "am")).toContain("20 m");
    expect(t("Take off to {alt}", { alt: "20 m" }, "am")).not.toBe("Take off to 20 m");
    expect(t("A string nobody wrapped", undefined, "am")).toBe("A string nobody wrapped");
  });
  it("translates core text part by part, keeping plain values", () => {
    const x = {
      tpl: "Link lost now: {what}.",
      vars: { what: { tpl: "hold position at {alt}", vars: { alt: { tpl: "30 m", vars: {} } } } },
    };
    expect(tr(x, "fallback", "en")).toBe("Link lost now: hold position at 30 m.");
    const am = tr(x, "fallback", "am");
    expect(am).toContain("30 m");
    expect(am).not.toContain("hold position");
    expect(tr(undefined, "Rendered by an older core", "am")).toBe("Rendered by an older core");
  });
});
