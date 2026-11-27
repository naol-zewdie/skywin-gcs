// Flight controls. Disabled controls always say why; dangerous ones sit behind a fold.

import { useState } from "react";
import type { AircraftState, AuthorityAction, FlightCommand, FlightMode, SessionInfo } from "@skywin/shared";
import { modeLabel, SELECTABLE_MODES } from "@skywin/shared";
import { airborne, controlState, outcomeOk } from "./commands";

export interface LastResult {
  title: string;
  ok: boolean;
  text: string;
  at: number;
}

export function Controls({
  a,
  session,
  busy,
  last,
  onCommand,
  onAuthority,
}: {
  a: AircraftState;
  session: SessionInfo;
  busy: boolean;
  last: LastResult | null;
  onCommand: (c: FlightCommand) => void;
  onAuthority: (a: AuthorityAction) => void;
}) {
  const st = controlState(session, a);
  const [alt, setAlt] = useState(20);
  const [mode, setMode] = useState<FlightMode>("position");
  const off = !st.enabled || busy;
  const inAir = airborne(a);
  const flyer = session.roles.includes("pilot") || session.roles.includes("commander");
  const commander = session.roles.includes("commander");
  const held = !!a.authority;

  return (
    <section className="panel controls">
      <header className="panel-head">Command authority</header>
      <div className="panel-body auth-row">
        <div className="auth-status">
          {st.holdsAuthority ? (
            <span className="t-ok">✓ This station flies {a.name}</span>
          ) : held ? (
            <span>
              Held by <b>{a.authority!.username}</b> at <span className="mono">{a.authority!.station}</span>
            </span>
          ) : (
            <span className="dim">Nobody holds authority</span>
          )}
        </div>
        {flyer && !held && (
          <button className="btn primary" disabled={busy} onClick={() => onAuthority({ kind: "claim" })}>
            Take authority
          </button>
        )}
        {st.holdsAuthority && (
          <button className="btn" disabled={busy || inAir} title={inAir ? "Release only on the ground, disarmed" : undefined} onClick={() => onAuthority({ kind: "release" })}>
            Release
          </button>
        )}
        {commander && held && !st.holdsAuthority && (
          <button className="btn danger" disabled={busy} onClick={() => onAuthority({ kind: "take_over" })}>
            Take over
          </button>
        )}
      </div>

      <header className="panel-head">Flight</header>
      <div className="panel-body">
        {st.reason && <p className="ctl-reason">{st.reason}</p>}
        <div className="ctl-grid">
          {a.armed ? (
            <button className="btn" disabled={off || inAir} title={inAir ? "Airborne: land first" : undefined} onClick={() => onCommand({ kind: "disarm" })}>
              Disarm
            </button>
          ) : (
            <button className="btn" disabled={off} onClick={() => onCommand({ kind: "arm" })}>
              Arm
            </button>
          )}
          <div className="takeoff">
            <button className="btn" disabled={off || !a.armed || inAir} title={!a.armed ? "Arm first" : undefined} onClick={() => onCommand({ kind: "takeoff", altitude_m: alt })}>
              Take off
            </button>
            <label className="alt-input">
              <input type="number" min={2} max={500} step={1} value={alt} onChange={(e) => setAlt(Number(e.target.value))} aria-label="Take-off altitude" className="mono" />
              <span>m</span>
            </label>
          </div>
          <button className="btn" disabled={off} onClick={() => onCommand({ kind: "hold" })}>
            Hold
          </button>
          <button className="btn" disabled={off} onClick={() => onCommand({ kind: "start_mission" })}>
            Mission
          </button>
          <button className="btn" disabled={off} onClick={() => onCommand({ kind: "return_to_launch" })}>
            Return
          </button>
          <button className="btn" disabled={off} onClick={() => onCommand({ kind: "land" })}>
            Land
          </button>
        </div>
        <div className="mode-row">
          <select value={mode} onChange={(e) => setMode(e.target.value as FlightMode)} disabled={off} aria-label="Flight mode">
            {SELECTABLE_MODES.map((m) => (
              <option key={m} value={m}>
                {modeLabel(m)}
              </option>
            ))}
          </select>
          <button className="btn" disabled={off} onClick={() => onCommand({ kind: "set_mode", mode })}>
            Set mode
          </button>
        </div>
        {last && (
          <p className={`last ${last.ok ? "t-ok" : "t-crit"}`} role="status">
            {last.ok ? "✓" : "✕"} <b>{last.title}</b> — {last.text}
          </p>
        )}
        <details className="danger-zone">
          <summary>Emergency</summary>
          <p className="dim">Tier 3: hold to confirm, reason recorded, commanders notified.</p>
          <div className="ctl-grid two">
            <button className="btn danger" disabled={off} onClick={() => onCommand({ kind: "force_disarm" })}>
              Force disarm
            </button>
            <button className="btn danger" disabled={off} onClick={() => onCommand({ kind: "flight_termination" })}>
              Flight termination
            </button>
          </div>
        </details>
      </div>
    </section>
  );
}

export { outcomeOk };
