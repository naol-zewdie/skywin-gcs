// Pure UI logic for the pilot station (unit-tested). The core enforces every rule again;
// this only decides what to offer and how to describe it.

import type { AircraftState, CommandOutcome, FlightCommand, Role, SessionInfo } from "@skywin/shared";
import { modeLabel } from "@skywin/shared";

export function commandTitle(c: FlightCommand): string {
  switch (c.kind) {
    case "arm":
      return "Arm";
    case "disarm":
      return "Disarm";
    case "takeoff":
      return `Take off to ${c.altitude_m.toFixed(0)} m`;
    case "land":
      return "Land";
    case "return_to_launch":
      return "Return to launch";
    case "hold":
      return "Hold position";
    case "start_mission":
      return "Start mission";
    case "set_mode":
      return `Switch to ${modeLabel(c.mode)}`;
    case "force_disarm":
      return "Force disarm";
    case "flight_termination":
      return "Flight termination";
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
  if (!s) return { enabled: false, reason: "Not logged in", holdsAuthority: false };
  if (!canFlyRole(s)) return { enabled: false, reason: "View only: your role cannot fly", holdsAuthority: false };
  if (!a) return { enabled: false, reason: "No aircraft", holdsAuthority: false };
  if (!a.connected) return { enabled: false, reason: "Aircraft not connected", holdsAuthority: holds };
  if (!holds) {
    const h = a.authority;
    return {
      enabled: false,
      reason: h ? `Authority held by ${h.username} at ${h.station}` : "Take command authority to fly",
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
  accepted: "Accepted",
  vehicle_denied: "Refused by aircraft",
  vehicle_failed: "Failed on aircraft",
  timed_out: "No acknowledgement",
  not_permitted: "Not permitted",
  no_authority: "No command authority",
  invalid: "Not possible now",
  not_connected: "Aircraft not connected",
  confirmation_expired: "Confirmation expired",
  cancelled: "Cancelled",
};

export function outcomeText(o: CommandOutcome): string {
  return OUTCOME_TEXT[o];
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
      ? { command: { kind: "takeoff", altitude_m: takeoffAlt }, label: `Take off to ${takeoffAlt.toFixed(0)} m`, hint: "Climbs above home, then holds." }
      : { command: { kind: "arm" }, label: "Arm", hint: "Starts the motors. Check the area is clear." };
  }
  if (a.mode === "return") return { command: { kind: "land" }, label: "Land here", hint: "Stops the return and lands where it is." };
  if (a.mode === "land") return { command: { kind: "hold" }, label: "Hold position", hint: "Stops the descent and holds." };
  return { command: { kind: "return_to_launch" }, label: "Return home", hint: "Flies home at the return altitude and lands." };
}
