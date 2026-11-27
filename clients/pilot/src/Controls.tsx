// Flight controls. One large next action that follows the flight, the rest one tap away,
// emergency actions folded. Disabled controls always say why.

import { useState } from "react";
import type { AircraftState, AuthorityAction, FlightCommand, FlightMode, SessionInfo } from "@skywin/shared";
import { Icon, modeLabel, SELECTABLE_MODES, type IconName } from "@skywin/shared";
import { airborne, controlState, nextAction, outcomeOk } from "./commands";

export interface LastResult {
  title: string;
  ok: boolean;
  text: string;
  at: number;
}

function Action({ icon, label, onClick, disabled, title }: { icon: IconName; label: string; onClick: () => void; disabled: boolean; title?: string }) {
  return (
    <button className="action" onClick={onClick} disabled={disabled} title={title}>
      <Icon name={icon} size={20} />
      <span>{label}</span>
    </button>
  );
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
  const next = nextAction(a, alt);

  return (
    <>
      <section className="rail-section authority" aria-label="Command authority">
        <Icon name={st.holdsAuthority ? "lock" : "unlock"} size={20} className={st.holdsAuthority ? "t-ok" : "dim"} />
        <div className="authority-text">
          {st.holdsAuthority ? (
            <>
              <strong>You fly {a.name}</strong>
              <span>Other stations can watch but not command.</span>
            </>
          ) : held ? (
            <>
              <strong>
                {a.authority!.username} flies {a.name}
              </strong>
              <span>From station {a.authority!.station}</span>
            </>
          ) : (
            <>
              <strong>Nobody flies {a.name}</strong>
              <span>{flyer ? "Take command to control it." : "You can watch this flight."}</span>
            </>
          )}
        </div>
        {flyer && !held && (
          <button className="btn primary" disabled={busy} onClick={() => onAuthority({ kind: "claim" })}>
            Take command
          </button>
        )}
        {st.holdsAuthority && (
          <button className="btn" disabled={busy || inAir} title={inAir ? "Hand back command only on the ground, disarmed" : undefined} onClick={() => onAuthority({ kind: "release" })}>
            Hand back
          </button>
        )}
        {commander && held && !st.holdsAuthority && (
          <button className="btn danger" disabled={busy} onClick={() => onAuthority({ kind: "take_over" })}>
            Take over
          </button>
        )}
      </section>

      <section className="rail-section flight" aria-label="Flight controls">
        {/* "Take command first" is already said in the authority row above. */}
        {st.reason && !(flyer && !held && a.connected) && <p className="ctl-reason">{st.reason}</p>}

        {next && (
          <div className="next">
            <button className="next-btn" disabled={off} onClick={() => onCommand(next.command)}>
              {next.label}
            </button>
            <p className="next-hint">{next.hint}</p>
          </div>
        )}

        {!inAir && a.armed && (
          <label className="alt-stepper">
            <span>Take-off altitude</span>
            <span className="stepper">
              <button type="button" onClick={() => setAlt((v) => Math.max(2, v - 5))} aria-label="Lower by 5 m" disabled={off}>
                −
              </button>
              <input type="number" min={2} max={500} value={alt} onChange={(e) => setAlt(Number(e.target.value))} className="num" aria-label="Take-off altitude in metres" />
              <span className="unit">m</span>
              <button type="button" onClick={() => setAlt((v) => Math.min(500, v + 5))} aria-label="Raise by 5 m" disabled={off}>
                +
              </button>
            </span>
          </label>
        )}

        <div className="actions">
          <Action icon="pause" label="Hold" onClick={() => onCommand({ kind: "hold" })} disabled={off} />
          <Action icon="route" label="Mission" onClick={() => onCommand({ kind: "start_mission" })} disabled={off} />
          <Action icon="return" label="Return" onClick={() => onCommand({ kind: "return_to_launch" })} disabled={off} />
          <Action icon="landing" label="Land" onClick={() => onCommand({ kind: "land" })} disabled={off} />
        </div>

        <div className="mode-row">
          <label className="select">
            <span className="sr-only">Flight mode</span>
            <select value={mode} onChange={(e) => setMode(e.target.value as FlightMode)} disabled={off}>
              {SELECTABLE_MODES.map((m) => (
                <option key={m} value={m}>
                  {modeLabel(m)}
                </option>
              ))}
            </select>
            <Icon name="chevron" size={16} />
          </label>
          <button className="btn" disabled={off} onClick={() => onCommand({ kind: "set_mode", mode })}>
            Switch mode
          </button>
          {a.armed && !inAir && (
            <button className="btn" disabled={off} onClick={() => onCommand({ kind: "disarm" })}>
              Disarm
            </button>
          )}
        </div>

        {last && (
          <p className={`result ${last.ok ? "ok" : "fail"}`} role="status">
            <Icon name={last.ok ? "check" : "x"} size={16} />
            <span>
              <strong>{last.title}</strong> {last.text}
            </span>
          </p>
        )}

        <details className="emergency">
          <summary>
            <Icon name="triangle" size={16} /> Emergency
          </summary>
          <p>You hold the button to confirm, give a reason, and commanders are told.</p>
          <div className="emergency-actions">
            <button className="btn danger" disabled={off} onClick={() => onCommand({ kind: "force_disarm" })}>
              Force disarm
            </button>
            <button className="btn danger" disabled={off} onClick={() => onCommand({ kind: "flight_termination" })}>
              Terminate flight
            </button>
          </div>
        </details>
      </section>
    </>
  );
}

export { outcomeOk };
