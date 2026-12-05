// Signing status for one aircraft (SE-03), as a pilot reads it: which key, whether the
// aircraft's traffic is signed with it, and whether the aircraft enforces signing.
// Status pairs an icon with text, never colour alone.

import type { SigningState } from "@skywin/shared";
import type { IconName } from "@skywin/shared";
import { t, tk } from "@skywin/shared";

export type SigningTone = "ok" | "caution" | "warning" | "unknown";

export interface SigningStatus {
  tone: SigningTone;
  icon: IconName;
  text: string;
  detail: string;
}

const ENFORCE: Record<number, string> = { 0: tk("aircraft does not enforce (MAV_SIGN_CFG 0)"), 1: tk("enforced except over USB"), 2: tk("enforced on every link") };

/** `null` signing state: this station does not sign. */
export function signingStatus(s: SigningState | null): SigningStatus {
  if (!s) return { tone: "unknown", icon: "unlock", text: t("Not signing"), detail: t("This station has no signing configured.") };
  const enforce = s.enforce == null ? t("enforcement not yet read") : ENFORCE[s.enforce] ? t(ENFORCE[s.enforce]) : `MAV_SIGN_CFG ${s.enforce}`;
  if (!s.key_id) {
    return { tone: "caution", icon: "unlock", text: t("No key"), detail: t("No key loaded for this aircraft; {enforce}.", { enforce }) };
  }
  if (s.invalid > 0) {
    return { tone: "warning", icon: "triangle", text: t("Signature mismatch"), detail: t("{n} frames in 10 s failed the check against key {key}; {enforce}.", { n: s.invalid, key: s.key_id, enforce }) };
  }
  if (s.unsigned > 0 && s.valid === 0) {
    return { tone: "warning", icon: "triangle", text: t("Aircraft not signing"), detail: t("Key {key} is held, but the aircraft sends unsigned frames; {enforce}.", { key: s.key_id, enforce }) };
  }
  if (s.enforce === 0) {
    return { tone: "caution", icon: "unlock", text: t("Signed, not enforced"), detail: t("Key {key}; {enforce}.", { key: s.key_id, enforce }) };
  }
  const pending = s.pending_key_id ? " " + t("New key {key} waits to be loaded.", { key: s.pending_key_id }) : "";
  return { tone: s.pending_key_id ? "caution" : "ok", icon: "lock", text: t("Signed"), detail: t("Key {key}; {enforce}.", { key: s.key_id, enforce }) + pending };
}
