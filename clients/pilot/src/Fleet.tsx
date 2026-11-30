// Fleet and maintenance (DP-03, DP-04): each aircraft's state with the reason, hours,
// maintenance items, the last FlightLens verdict, and battery cycles.

import { useState } from "react";
import type { BatteryInfo, FleetAircraft, FleetState } from "@skywin/shared";
import { Icon, type IconName } from "@skywin/shared";

const STATE: Record<FleetState, { label: string; icon: IconName; cls: string }> = {
  ready: { label: "Ready", icon: "check", cls: "st-ready" },
  check_required: { label: "Check required", icon: "diamond", cls: "st-check" },
  in_maintenance: { label: "In maintenance", icon: "x", cls: "st-maint" },
  flying: { label: "Flying", icon: "power", cls: "st-flying" },
};

const VERDICT: Record<string, string> = { healthy: "Healthy", attention: "Attention", problem: "Problem", insufficient_data: "Not enough data" };

function Aircraft({
  a,
  canMaintain,
  busy,
  onDone,
  onService,
}: {
  a: FleetAircraft;
  canMaintain: boolean;
  busy: boolean;
  onDone: (item: string) => void;
  onService: (out: boolean, note: string | null) => void;
}) {
  const [note, setNote] = useState("");
  const s = STATE[a.state];
  return (
    <article className="fleet-card">
      <header>
        <strong>{a.name}</strong>
        <span className={`fleet-state ${s.cls}`}>
          <Icon name={s.icon} size={14} />
          {s.label}
        </span>
      </header>
      {a.reasons.length > 0 && (
        <ul className="fleet-reasons">
          {a.reasons.map((r) => (
            <li key={r}>{r}</li>
          ))}
        </ul>
      )}
      <dl className="facts">
        <div>
          <dt>Flight hours</dt>
          <dd className="num">{a.hours.toFixed(1)}</dd>
        </div>
        <div>
          <dt>Flights</dt>
          <dd className="num">{a.flights}</dd>
        </div>
        <div>
          <dt>Last FlightLens</dt>
          <dd>
            {a.last_verdict ? (
              a.last_report_url ? (
                <a href={a.last_report_url} target="_blank" rel="noreferrer" className={`verdict v-${a.last_verdict}`}>
                  {VERDICT[a.last_verdict] ?? a.last_verdict}
                </a>
              ) : (
                <span className={`verdict v-${a.last_verdict}`}>{VERDICT[a.last_verdict] ?? a.last_verdict}</span>
              )
            ) : (
              "—"
            )}
          </dd>
        </div>
      </dl>
      <ul className="maint">
        {a.items.map((i) => (
          <li key={i.id} className={i.due ? "is-due" : ""}>
            <div className="maint-head">
              <span>{i.text}</span>
              <span className="num">
                {i.used.toFixed(1)} / {i.limit.toFixed(0)} {i.unit}
              </span>
            </div>
            <div className="bar small" aria-hidden="true">
              <span style={{ width: `${Math.min(100, (100 * i.used) / i.limit)}%` }} />
            </div>
            {canMaintain && i.used > 0 && (
              <button className="link-btn" disabled={busy} onClick={() => onDone(i.id)}>
                Mark done
              </button>
            )}
          </li>
        ))}
      </ul>
      {canMaintain &&
        (a.state === "in_maintenance" ? (
          <button className="btn small" disabled={busy} onClick={() => onService(false, null)}>
            Return to service
          </button>
        ) : (
          a.state !== "flying" && (
            <div className="service">
              <input value={note} onChange={(e) => setNote(e.target.value)} placeholder="Why it is out of service" aria-label={`Reason to take ${a.name} out of service`} />
              <button className="btn small" disabled={busy || note.trim().length < 3} onClick={() => onService(true, note.trim())}>
                Take out of service
              </button>
            </div>
          )
        ))}
    </article>
  );
}

export function Fleet({
  aircraft,
  batteries,
  flightlens,
  canMaintain,
  busy,
  onRefresh,
  onDone,
  onService,
}: {
  aircraft: FleetAircraft[] | null;
  batteries: BatteryInfo[];
  flightlens: string | null;
  canMaintain: boolean;
  busy: boolean;
  onRefresh: () => void;
  onDone: (aircraft: string, item: string) => void;
  onService: (aircraft: string, out: boolean, note: string | null) => void;
}) {
  return (
    <>
      <section className="rail-section">
        <div className="section-head">
          <h3>Fleet</h3>
          <button className="btn small" onClick={onRefresh}>
            Refresh
          </button>
        </div>
        {aircraft === null ? (
          <p className="dim small">Loading…</p>
        ) : (
          <div className="fleet">
            {aircraft.map((a) => (
              <Aircraft
                key={a.name}
                a={a}
                canMaintain={canMaintain}
                busy={busy}
                onDone={(item) => onDone(a.name, item)}
                onService={(out, note) => onService(a.name, out, note)}
              />
            ))}
          </div>
        )}
        <p className="dim small">
          Hours come from mission records. {flightlens ? `Verdicts from FlightLens at ${flightlens}.` : "FlightLens is not configured on this station."}
        </p>
      </section>
      <section className="rail-section">
        <h3>Batteries</h3>
        {batteries.length === 0 ? (
          <p className="dim small">No battery numbers recorded yet. The pre-flight checklist asks for one.</p>
        ) : (
          <ul className="batteries">
            {batteries.map((b) => (
              <li key={b.id} className={b.due ? "is-due" : ""}>
                <span>Battery {b.id}</span>
                <span className="num">
                  {b.cycles} / {b.max_cycles} cycles
                </span>
                {b.due && <span className="tag tag-crit">Retire</span>}
              </li>
            ))}
          </ul>
        )}
      </section>
    </>
  );
}
