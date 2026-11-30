// Commander overview (MO-01): every aircraft at a glance, who holds flight and camera
// authority, pending handovers, and checklist / mission progress. Selecting one opens its
// authority controls below the list.

import type { AircraftState } from "@skywin/shared";
import { Icon, distance, modeLabel, num } from "@skywin/shared";

function runText(a: AircraftState): string | null {
  const r = a.run;
  if (!r) return null;
  if (r.closed) return `Record closed${r.outcome ? `: ${r.outcome.replace(/_/g, " ")}` : ""}`;
  const phase = r.phases.find((p) => !p.complete);
  return phase ? `Checklist: ${phase.name}` : "Checklist complete";
}

function holderText(h: AircraftState["authority"]): string {
  if (!h) return "nobody";
  return `${h.username} @ ${h.station}${h.disconnected ? " (reconnecting)" : ""}`;
}

export function Overview({ aircraft, selected, onSelect }: { aircraft: AircraftState[]; selected: number | null; onSelect: (id: number) => void }) {
  if (aircraft.length === 0) {
    return (
      <section className="rail-section rail-empty">
        <h3>No aircraft yet</h3>
        <p>Aircraft appear here as soon as their autopilot heartbeat arrives.</p>
      </section>
    );
  }
  return (
    <section className="rail-section overview" aria-label="All aircraft">
      <h3>
        Aircraft <span className="count">{aircraft.length}</span>
      </h3>
      <ul className="ov-list">
        {aircraft.map((a) => {
          const t = a.authority?.transfer;
          const prog = a.mission?.progress;
          const run = runText(a);
          return (
            <li key={a.system_id}>
              <button className={`ov-card ${a.system_id === selected ? "on" : ""} ${a.connected ? "" : "lost"}`} onClick={() => onSelect(a.system_id)} aria-pressed={a.system_id === selected}>
                <span className="ov-head">
                  <span className={`link-dot ${a.connected ? "up" : "down"}`} aria-hidden="true" />
                  <strong>{a.name}</strong>
                  <span className="ov-mode">{a.connected ? modeLabel(a.mode) : "Link lost"}</span>
                  {a.armed && <span className="tag tag-ok">Armed</span>}
                </span>
                <span className={`ov-nums num ${a.position.stale ? "stale" : ""}`}>
                  <span>{num(a.alt_rel_m, 0, " m")}</span>
                  <span>{num(a.battery_pct, 0, "%")}</span>
                  <span>{distance(a.distance_home_m)} from home</span>
                </span>
                <span className="ov-auth">
                  <Icon name="lock" size={14} /> Flight: {holderText(a.authority)}
                </span>
                <span className="ov-auth">
                  <Icon name="camera" size={14} /> Camera: {holderText(a.payload_authority)}
                </span>
                {t && (
                  <span className="ov-transfer">
                    {t.kind === "request" ? `${t.from_station} requests command` : `${t.from_station} offers command to ${t.to_station}`} ·{" "}
                    {Math.ceil(t.expires_in_ms / 1000)} s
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
