// Amharic review sheet for operators (NF-07). Writes the catalogue as a CSV that opens in
// Excel or LibreOffice: safety wording first, then the rest, each with where it is used and
// empty columns for the reviewer. Corrections go back into shared/src/i18n-am.ts.
//
//   node clients/scripts/am-review.mjs [out.csv]     (default: amharic-review.csv here)

import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const shared = join(dirname(fileURLToPath(import.meta.url)), "..", "shared", "src");

/** `  "key": "value",` and `  "key",` lines of a generated TypeScript file, JSON-quoted. */
function entries(text) {
  const out = [];
  for (const line of text.split("\n")) {
    const pair = /^\s+("(?:[^"\\]|\\.)*"): ("(?:[^"\\]|\\.)*"),?\s*$/.exec(line);
    if (pair) out.push([JSON.parse(pair[1]), JSON.parse(pair[2])]);
    else {
      const one = /^\s+("(?:[^"\\]|\\.)*"),?\s*$/.exec(line);
      if (one) out.push([JSON.parse(one[1]), null]);
    }
  }
  return out;
}

const catalogue = entries(readFileSync(join(shared, "i18n-am.ts"), "utf8"));
const texts = readFileSync(join(shared, "schema", "CoreTexts.ts"), "utf8");
const [coreSrc, dataSrc] = texts.split("DATA_TEXTS");
const core = new Set(entries(coreSrc).map(([en]) => en));
const data = new Set(entries(dataSrc).map(([en]) => en));

// Wording an operator acts on in a hurry: commands that move the aircraft, failsafes, alerts.
const SAFETY = /\b(arm|disarm|terminat|kill|force|return|land|take[- ]?over|take ?off|failsafe|link|battery|geofence|gps|estimator|ekf|abort|emergency|confirm|motor|authority|lost|loss|hold|altitude|wind|people|clear)/i;

const rows = catalogue.map(([en, am]) => ({
  safety: SAFETY.test(en),
  source: core.has(en) ? "core" : data.has(en) ? "procedure/template" : "station",
  en,
  am,
}));
rows.sort((a, b) => Number(b.safety) - Number(a.safety));

const q = (s) => `"${String(s ?? "").replace(/"/g, '""')}"`;
const lines = [
  ["#", "Safety wording", "Written by", "English", "Amharic", "OK (yes/no)", "Better Amharic", "Reviewer note"].map(q).join(","),
  ...rows.map((r, i) => [i + 1, r.safety ? "yes" : "", r.source, r.en, r.am, "", "", ""].map(q).join(",")),
];
const out = process.argv[2] ?? "amharic-review.csv";
// BOM so Excel reads the file as UTF-8.
writeFileSync(out, "﻿" + lines.join("\r\n") + "\r\n", "utf8");
console.log(`${out}: ${rows.length} texts, ${rows.filter((r) => r.safety).length} safety wording first. Keep {placeholders} as they are.`);
