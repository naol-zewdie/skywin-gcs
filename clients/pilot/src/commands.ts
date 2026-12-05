// Pure UI logic for the pilot station (unit-tested). The core enforces every rule again;
// this only decides what to offer and how to describe it.

import type { AircraftState, CommandOutcome, FlightCommand, Role, SessionInfo } from "@skywin/shared";
import { t, tk, altitude, modeLabel } from "@skywin/shared";

export function commandTitle(c: FlightCommand): string {
  switch (c.kind) {
    case "arm":
      return t("Arm");
    case "disarm":
      return t("Disarm");
    case "takeoff":
      return t("Take off to {alt}", { alt: altitude(c.altitude_m, 0) });
    case "land":
      return t("Land");
    case "return_to_launch":
      return t("Return to launch");
    case "hold":
      return t("Hold position");
    case "start_mission":
      return t("Start mission");
    case "set_mode":
      return t("Switch to {mode}", { mode: modeLabel(c.mode) });
    case "force_disarm":
      return t("Force disarm");
    case "flight_termination":
      return t("Flight termination");
  }
}

const FLYING_ROLES: Role[] = ["pilot", "commander"];

export function canFlyRole(s: SessionInfo | null): boolean {
  return !!s && s.roles.some((r) => FLYING_ROLES.includes(r));
}

export interface ControlState {
  enabled: boolean;
  /** Why the flight controls are disabled, shown to the operator. */
  reason: string | null;
  holdsAuthority: boolean;
}

export function controlState(s: SessionInfo | null, a: AircraftState | null): ControlState {
  const holds = !!s && !!a?.authority && a.authority.station === s.station && a.authority.username === s.username;
  if (!s) return { enabled: false, reason: t("Not logged in"), holdsAuthority: false };
  if (!canFlyRole(s)) return { enabled: false, reason: t("View only: your role cannot fly"), holdsAuthority: false };
  if (!a) return { enabled: false, reason: t("No aircraft"), holdsAuthority: false };
  if (!a.connected) return { enabled: false, reason: t("Aircraft not connected"), holdsAuthority: holds };
  if (!holds) {
    const h = a.authority;
    return {
      enabled: false,
      reason: h ? t("Authority held by {user} at {station}", { user: h.username, station: h.station }) : t("Take command authority to fly"),
      holdsAuthority: false,
    };
  }
  return { enabled: true, reason: null, holdsAuthority: true };
}

export function airborne(a: AircraftState | null): boolean {
  if (!a) return true;
  if (a.landed === "on_ground") return false;
  if (a.landed === null || a.landed === "undefined") return a.armed !== false;
  return true;
}

const OUTCOME_TEXT: Record<CommandOutcome, string> = {
  accepted: tk("Accepted"),
  vehicle_denied: tk("Refused by aircraft"),
  vehicle_failed: tk("Failed on aircraft"),
  timed_out: tk("No acknowledgement"),
  not_permitted: tk("Not permitted"),
  no_authority: tk("No command authority"),
  invalid: tk("Not possible now"),
  not_connected: tk("Aircraft not connected"),
  confirmation_expired: tk("Confirmation expired"),
  cancelled: tk("Cancelled"),
};

export function outcomeText(o: CommandOutcome): string {
  return t(OUTCOME_TEXT[o]);
}

export function outcomeOk(o: CommandOutcome): boolean {
  return o === "accepted";
}

export interface NextAction {
  command: FlightCommand;
  label: string;
  hint: string;
}

/**
 * The one action the operator most likely needs now, shown as the large button.
 * On the ground: arm, then take off. In the air: the safe default is to come home;
 * once returning, landing where it is.
 */
export function nextAction(a: AircraftState | null, takeoffAlt: number): NextAction | null {
  if (!a || a.armed === null) return null;
  if (!airborne(a)) {
    return a.armed
      ? { command: { kind: "takeoff", altitude_m: takeoffAlt }, label: t("Take off to {alt}", { alt: altitude(takeoffAlt, 0) }), hint: t("Climbs above home, then holds.") }
      : { command: { kind: "arm" }, label: t("Arm"), hint: t("Starts the motors. Check the area is clear.") };
  }
  if (a.mode === "return") return { command: { kind: "land" }, label: t("Land here"), hint: t("Stops the return and lands where it is.") };
  if (a.mode === "land") return { command: { kind: "hold" }, label: t("Hold position"), hint: t("Stops the descent and holds.") };
  return { command: { kind: "return_to_launch" }, label: t("Return home"), hint: t("Flies home at the return altitude and lands.") };
}
