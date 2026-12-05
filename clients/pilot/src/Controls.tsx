// Flight controls. One large next action that follows the flight, the rest one tap away,
// emergency actions folded. Disabled controls always say why.

import { useState } from "react";
import type { AircraftState, AuthorityAction, FlightCommand, FlightMode, SessionInfo } from "@skywin/shared";
import { t, altToMetres, altUnit, altValue, Icon, modeLabel, SELECTABLE_MODES, type IconName } from "@skywin/shared";
import { airborne, controlState, nextAction, outcomeOk } from "./commands";
import { AuthorityPanel } from "./AuthorityPanel";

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
  // Kept in metres (what the core takes); shown and stepped in this station's altitude unit.
  const [alt, setAlt] = useState(20);
  const shown = Math.round(altValue(alt));
  const toMetres = (v: number) => Math.round(altToMetres(v) * 10) / 10;
  const step = (d: number) => setAlt(Math.min(500, Math.max(2, toMetres(shown + d))));
  const [mode, setMode] = useState<FlightMode>("position");
  const off = !st.enabled || busy;
  const inAir = airborne(a);
  const flyer = session.roles.includes("pilot") || session.roles.includes("commander");
  const held = !!a.authority;
  const next = nextAction(a, alt);

  return (
    <>
      <AuthorityPanel a={a} session={session} busy={busy} onAuthority={onAuthority} />

      <section className="rail-section flight" aria-label={t("Flight controls")}>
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
            <span>{t("Take-off altitude")}</span>
            <span className="stepper">
              <button type="button" onClick={() => step(-5)} aria-label={t("Lower by 5 {unit}", { unit: altUnit() })} disabled={off}>
                −
              </button>
              <input type="number" min={Math.ceil(altValue(2))} max={Math.floor(altValue(500))} value={shown} onChange={(e) => setAlt(toMetres(Number(e.target.value)))} className="num" aria-label={altUnit() === "ft" ? t("Take-off altitude in feet") : t("Take-off altitude in metres")} />
              <span className="unit">{altUnit()}</span>
              <button type="button" onClick={() => step(5)} aria-label={t("Raise by 5 {unit}", { unit: altUnit() })} disabled={off}>
                +
              </button>
            </span>
          </label>
        )}

        <div className="actions">
          <Action icon="pause" label={t("Hold")} onClick={() => onCommand({ kind: "hold" })} disabled={off} />
          <Action icon="route" label={t("Mission")} onClick={() => onCommand({ kind: "start_mission" })} disabled={off} />
          <Action icon="return" label={t("Return")} onClick={() => onCommand({ kind: "return_to_launch" })} disabled={off} />
          <Action icon="landing" label={t("Land")} onClick={() => onCommand({ kind: "land" })} disabled={off} />
        </div>

        <div className="mode-row">
          <label className="select">
            <span className="sr-only">{t("Flight mode")}</span>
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
            {t("Switch mode")}
          </button>
          {a.armed && !inAir && (
            <button className="btn" disabled={off} onClick={() => onCommand({ kind: "disarm" })}>
              {t("Disarm")}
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
            <Icon name="triangle" size={16} /> {t("Emergency")}
          </summary>
          <p>{t("You hold the button to confirm, give a reason, and commanders are told.")}</p>
          <div className="emergency-actions">
            <button className="btn danger" disabled={off} onClick={() => onCommand({ kind: "force_disarm" })}>
              {t("Force disarm")}
            </button>
            <button className="btn danger" disabled={off} onClick={() => onCommand({ kind: "flight_termination" })}>
              {t("Terminate flight")}
            </button>
          </div>
        </details>
      </section>
    </>
  );
}

export { outcomeOk };
