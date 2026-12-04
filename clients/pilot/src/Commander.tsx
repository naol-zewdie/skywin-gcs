// Commander overview (MO-01): every aircraft at a glance, who holds flight and camera
// authority, pending handovers, and checklist / mission progress. Selecting one opens its
// authority controls below the list.

import type { AircraftState } from "@skywin/shared";
import { t, tk, Icon, altitude, distance, modeLabel, num } from "@skywin/shared";

const OUTCOME: Record<string, string> = { completed: tk("Completed"), partial: tk("Partial"), aborted: tk("Aborted") };

function runText(a: AircraftState): string | null {
  const r = a.run;
  if (!r) return null;
  if (r.closed) return r.outcome ? t("Record closed: {outcome}", { outcome: t(OUTCOME[r.outcome] ?? r.outcome) }) : t("Record closed");
  const phase = r.phases.find((p) => !p.complete);
  return phase ? t("Checklist: {phase}", { phase: phase.name }) : t("Checklist complete");
}

function holderText(h: AircraftState["authority"]): string {
  if (!h) return t("nobody");
  return `${h.username} @ ${h.station}${h.disconnected ? ` (${t("reconnecting")})` : ""}`;
}

export function Overview({ aircraft, selected, onSelect }: { aircraft: AircraftState[]; selected: number | null; onSelect: (id: number) => void }) {
  if (aircraft.length === 0) {
    return (
      <section className="rail-section rail-empty">
        <h3>{t("No aircraft yet")}</h3>
        <p>{t("Aircraft appear here as soon as their autopilot heartbeat arrives.")}</p>
      </section>
    );
  }
  return (
    <section className="rail-section overview" aria-label={t("All aircraft")}>
      <h3>
        Aircraft <span className="count">{aircraft.length}</span>
      </h3>
      <ul className="ov-list">
        {aircraft.map((a) => {
          const tr = a.authority?.transfer;
          const prog = a.mission?.progress;
          const run = runText(a);
          return (
            <li key={a.system_id}>
              <button className={`ov-card ${a.system_id === selected ? "on" : ""} ${a.connected ? "" : "lost"}`} onClick={() => onSelect(a.system_id)} aria-pressed={a.system_id === selected}>
                <span className="ov-head">
                  <span className={`link-dot ${a.connected ? "up" : "down"}`} aria-hidden="true" />
                  <strong>{a.name}</strong>
                  <span className="ov-mode">{a.connected ? modeLabel(a.mode) : t("Link lost")}</span>
                  {a.armed && <span className="tag tag-ok">{t("Armed")}</span>}
                </span>
                <span className={`ov-nums num ${a.position.stale ? "stale" : ""}`}>
                  <span>{altitude(a.alt_rel_m, 0)}</span>
                  <span>{num(a.battery_pct, 0, "%")}</span>
                  <span>{t("{distance} from home", { distance: distance(a.distance_home_m) })}</span>
                </span>
                <span className="ov-auth">
                  <Icon name="lock" size={14} /> Flight: {holderText(a.authority)}
                </span>
                <span className="ov-auth">
                  <Icon name="camera" size={14} /> Camera: {holderText(a.payload_authority)}
                </span>
                {tr && (
                  <span className="ov-transfer">
                    {tr.kind === "request" ? t("{station} requests command", { station: tr.from_station }) : t("{from} offers command to {to}", { from: tr.from_station, to: tr.to_station ?? "?" })} ·{" "}
                    {Math.ceil(tr.expires_in_ms / 1000)} s
                  </span>
                )}
                {prog && (
                  <span className="ov-progress">
                    <span className="bar" aria-hidden="true">
                      <span style={{ width: `${Math.min(100, Math.max(0, prog.percent))}%` }} />
                    </span>
                    <span className="num">{Math.round(prog.percent)}%</span>
                  </span>
                )}
                {run && <span className="ov-run">{run}</span>}
              </button>
            </li>
          );
        })}
      </ul>
    </section>
  );
}
