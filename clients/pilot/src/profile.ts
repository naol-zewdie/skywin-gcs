// Station profiles (MO-01): the same client laid out for the job at this screen.
// A profile is a layout, not a permission: the core still checks every request by role.

import type { Role } from "@skywin/shared";
import { tk } from "@skywin/shared";

export type Profile = "pilot" | "payload" | "commander" | "viewer";

export interface ProfileInfo {
  label: string;
  title: string;
  verb: string;
  hint: string;
  /** The role the layout needs; without it the station falls back to the viewer layout. */
  needs: Role | null;
  /** Snapshot rate cap for slow remote links (MO-03). */
  maxRateHz: number | null;
}

export const PROFILES: Record<Profile, ProfileInfo> = {
  pilot: { label: tk("Pilot"), title: tk("Pilot station"), verb: tk("fly aircraft"), hint: tk("Flight controls, checklists and mission planning."), needs: "pilot", maxRateHz: null },
  payload: { label: tk("Payload"), title: tk("Payload station"), verb: tk("run the camera"), hint: tk("Camera and gimbal control, points of interest."), needs: "payload", maxRateHz: null },
  commander: { label: tk("Commander"), title: tk("Commander station"), verb: tk("oversee every aircraft"), hint: tk("All aircraft, authority handovers and take-over."), needs: "commander", maxRateHz: null },
  viewer: { label: tk("Viewer"), title: tk("Viewer station"), verb: tk("watch flights"), hint: tk("Read-only, 2 updates a second for remote links."), needs: null, maxRateHz: 2 },
};

const KEY = "skywin.profile";

export function savedProfile(): Profile {
  try {
    const p = localStorage.getItem(KEY);
    if (p && p in PROFILES) return p as Profile;
  } catch {
    /* storage unavailable */
  }
  return "pilot";
}

export function saveProfile(p: Profile) {
  try {
    localStorage.setItem(KEY, p);
  } catch {
    /* storage unavailable: the choice lasts until reload */
  }
}

/** The layout this user actually gets: the chosen one if their roles allow it, otherwise viewer. */
export function effectiveProfile(chosen: Profile, roles: Role[]): Profile {
  const need = PROFILES[chosen].needs;
  if (need === null) return chosen;
  if (roles.includes(need)) return chosen;
  // Commanders may use the pilot and payload layouts too.
  if ((chosen === "pilot" || chosen === "payload") && roles.includes("commander")) return chosen;
  return "viewer";
}
