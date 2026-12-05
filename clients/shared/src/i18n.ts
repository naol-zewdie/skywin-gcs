// Interface language (NF-07: English and Amharic UI). Strings are written in English in the
// code and wrapped in t(); the Amharic catalogue (i18n-am.ts) is keyed by the English text,
// so a missing translation shows English, never a blank. `i18n.test.ts` fails when a wrapped
// string has no Amharic entry. Values from the core (names, numbers, ids) are passed in as
// {placeholders} and never translated.

import { useSyncExternalStore } from "react";
import { AM } from "./i18n-am";
import type { Text } from "./schema/Text";

export type Lang = "en" | "am";
export const LANGS: Record<Lang, string> = { en: "English", am: "አማርኛ" };

const KEY = "skywin.lang";

function load(): Lang {
  try {
    const v = globalThis.localStorage?.getItem(KEY);
    if (v === "en" || v === "am") return v;
  } catch {
    /* storage unavailable */
  }
  return "en";
}

let current: Lang = load();
const listeners = new Set<() => void>();

export function language(): Lang {
  return current;
}

export function setLanguage(l: Lang) {
  current = l;
  try {
    globalThis.localStorage?.setItem(KEY, l);
  } catch {
    /* the choice lasts until reload */
  }
  if (typeof document !== "undefined") document.documentElement.lang = l;
  listeners.forEach((f) => f());
}

export function useLanguage(): Lang {
  return useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => current,
  );
}

/** Marks a string translated later with t(label) (tables of labels), for the coverage test. */
export const tk = (en: string): string => en;

/** Translate an English UI string, then fill {placeholders}. */
export function t(en: string, vars?: Record<string, string | number>, lang: Lang = current): string {
  const s = lang === "am" ? (AM[en] ?? en) : en;
  return vars ? s.replace(/\{(\w+)\}/g, (m, k: string) => (k in vars ? String(vars[k]) : m)) : s;
}

/**
 * Text the core wrote (alerts, confirmations, what-next): its English template and values,
 * translated part by part. Values that are plain (names, figures, PX4's words) show as sent.
 * Without a template (an older core), the English the core rendered is shown.
 */
export function tr(x: Text | null | undefined, fallback = "", lang: Lang = current): string {
  if (!x || !x.tpl) return fallback;
  const vars: Record<string, string> = {};
  for (const [k, v] of Object.entries(x.vars ?? {})) if (v) vars[k] = tr(v, "", lang);
  return t(x.tpl, vars, lang);
}
