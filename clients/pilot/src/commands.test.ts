import { describe, expect, it } from "vitest";
import type { AircraftState, SessionInfo } from "@skywin/shared";
import { airborne, commandTitle, controlState, nextAction, outcomeText } from "./commands";

const session = (roles: SessionInfo["roles"], station = "pilot-1", username = "p1"): SessionInfo => ({
  token: "t",
  username,
  display_name: username,
  roles,
  station,
});

const fresh = { age_ms: 50, stale: false };
function aircraft(over: Partial<AircraftState> = {}): AircraftState {
  return {
    system_id: 1, name: "SW-01", connected: true, autopilot: "PX4", vehicle_type: "QUADROTOR",
    heartbeat: fresh, mode: "hold", armed: false, system_status: "STANDBY", landed: "on_ground",
    position: fresh, lat: 9, lon: 38, alt_amsl_m: 2355, alt_rel_m: 0, heading_deg: 0, vn_ms: 0, ve_ms: 0, vd_ms: 0,
    attitude: fresh, roll_deg: 0, pitch_deg: 0, yaw_deg: 0,
    hud: fresh, airspeed_ms: 0, groundspeed_ms: 0, climb_ms: 0, throttle_pct: 0,
    battery: fresh, battery_v: 16, battery_a: 1, battery_pct: 90, cell_spread_v: 0.01,
    gps: fresh, gps_fix: "3D_FIX", gps_fix_ok: true, satellites: 14, hdop: 0.7,
    health: fresh, sensors: [], home: null, distance_home_m: null, active_link: "radio",
    authority: null, payload_authority: null, gimbal: null, signing: null, video: null, track: [], time_boot_ms: 0, mission: null, run: null,
    autopilot_version: null, what_next: [], battery_rate_pct_min: null, camera_triggers: null, time_on_station_s: null,
    ...over,
  };
}

describe("controlState", () => {
  it("observers never get flight controls", () => {
    const s = controlState(session(["observer"]), aircraft());
    expect(s.enabled).toBe(false);
    expect(s.reason).toMatch(/View only/);
  });

  it("needs authority, and names the holder", () => {
    expect(controlState(session(["pilot"]), aircraft()).reason).toMatch(/Take command authority/);
    const held = aircraft({ authority: { station: "pilot-2", username: "p2", disconnected: false, grace_left_ms: null, transfer: null } });
    expect(controlState(session(["pilot"]), held).reason).toBe("Authority held by p2 at pilot-2");
  });

  it("enabled for the holding station and user only", () => {
    const a = aircraft({ authority: { station: "pilot-1", username: "p1", disconnected: false, grace_left_ms: null, transfer: null } });
    expect(controlState(session(["pilot"]), a).enabled).toBe(true);
    expect(controlState(session(["pilot"], "pilot-1", "other"), a).enabled).toBe(false);
  });

  it("disabled when the aircraft is lost", () => {
    const a = aircraft({ connected: false, authority: { station: "pilot-1", username: "p1", disconnected: false, grace_left_ms: null, transfer: null } });
    expect(controlState(session(["pilot"]), a).reason).toBe("Aircraft not connected");
  });
});

describe("airborne", () => {
  it("unknown counts as airborne", () => {
    expect(airborne(aircraft({ landed: null, armed: null }))).toBe(true);
    expect(airborne(aircraft({ landed: null, armed: false }))).toBe(false);
    expect(airborne(aircraft({ landed: "in_air", armed: true }))).toBe(true);
    expect(airborne(null)).toBe(true);
  });
});

describe("text", () => {
  it("titles and outcomes", () => {
    expect(commandTitle({ kind: "takeoff", altitude_m: 20 })).toBe("Take off to 20 m");
    expect(commandTitle({ kind: "set_mode", mode: "return" })).toBe("Switch to Return");
    expect(outcomeText("no_authority")).toBe("No command authority");
  });
});

describe("nextAction", () => {
  it("follows the flight from ground to landing", () => {
    expect(nextAction(aircraft({ armed: false }), 20)?.label).toBe("Arm");
    expect(nextAction(aircraft({ armed: true }), 25)?.command).toEqual({ kind: "takeoff", altitude_m: 25 });
    expect(nextAction(aircraft({ armed: true, landed: "in_air", mode: "mission" }), 20)?.label).toBe("Return home");
    expect(nextAction(aircraft({ armed: true, landed: "in_air", mode: "return" }), 20)?.label).toBe("Land here");
    expect(nextAction(aircraft({ armed: null }), 20)).toBeNull();
  });
});
