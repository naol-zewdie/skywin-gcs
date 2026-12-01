// Fleet across all stations (DP-04), with the same rules as each station's fleet view.
// Maintenance is recorded at the stations; this page reads it from their audit logs.

import { Fragment, useState } from "react";
import type { FleetState, IconName } from "@skywin/shared";
import { Icon } from "@skywin/shared/src/components/Icon";
import { DASH } from "@skywin/shared/src/format";
import type { FleetEntry, OpsApi } from "./api";
import { ago, STATE_LABEL, stateCounts, utc, VERDICT_LABEL, versionState } from "./model";
import { PageHead } from "./PageHead";
import { useLoad, useNow } from "./useLoad";
import { go } from "./App";

const STATE_ICON: Record<FleetState, IconName> = { ready: "check", check_required: "diamond", in_maintenance: "x", flying: "power" };
const STATE_CLS: Record<FleetState, string> = { ready: "st-ready", check_required: "st-check", in_maintenance: "st-maint", flying: "st-flying" };

export function StateChip({ state }: { state: FleetState }) {
  return (
    <span className={`chip ${STATE_CLS[state]}`}>
      <Icon name={STATE_ICON[state]} size={13} />
      {STATE_LABEL[state]}
    </span>
  );
}

export function Verdict({ v, url }: { v: string | null; url?: string | null }) {
  if (!v) return <span className="dim">{DASH}</span>;
  const label = VERDICT_LABEL[v] ?? v;
  return url ? (
    <a className={`verdict v-${v}`} href={url} target="_blank" rel="noreferrer">
      {label}
    </a>
  ) : (
    <span className={`verdict v-${v}`}>{label}</span>
  );
}

function Detail({ a, now }: { a: FleetEntry; now: number }) {
  return (
    <div className="ac-detail">
      {a.reasons.length > 0 && (
        <ul className="reasons">
          {a.reasons.map((r) => (
            <li key={r}>{r}</li>
          ))}
        </ul>
      )}
      <div className="items">
        {a.items.map((i) => (
          <div key={i.id} className={`item ${i.due ? "is-due" : ""}`}>
            <div className="item-head">
              <span>{i.text}</span>
              <span className="num">
                {i.used.toFixed(1)} / {i.limit.toFixed(0)} {i.unit}
              </span>
            </div>
            <div className="meter" aria-hidden="true">
              <span style={{ width: `${Math.min(100, (100 * i.used) / i.limit)}%` }} />
            </div>
            <small className="dim">{i.last_done_utc_ms ? `Last done ${ago(i.last_done_utc_ms, now)}` : "Not recorded as done yet"}</small>
          </div>
        ))}
      </div>
      <div className="ac-links">
        <button className="link-btn" onClick={() => go("records", null, { aircraft: a.name })}>
          Records for {a.name}
        </button>
        <span className="dim">Flown from {a.stations.join(", ") || DASH}</span>
      </div>
    </div>
  );
}

export function FleetPage({ api }: { api: OpsApi }) {
  const load = useLoad(() => api.fleet(), [api]);
  const now = useNow();
  const [open, setOpen] = useState<string | null>(null);
  const stations = useLoad(() => api.stations(), [api], 60_000);
  const f = load.data;
  const outdated = f ? (stations.data ?? []).filter((s) => versionState(s.version, f.server_version) === "outdated").map((s) => s.name) : [];

  return (
    <>
      <PageHead title="Fleet" sub="Every aircraft that has flown from a field station. States follow the maintenance rules and the last FlightLens verdict." load={load} now={now} />
      {outdated.length > 0 && (
        <p className="callout warn">
          <Icon name="alert" size={16} />
          <span>
            Older software on {outdated.join(", ")}.{" "}
            <a href="#/stations" className="link-btn">
              See stations
            </a>
          </span>
        </p>
      )}
      {f && (
        <>
          <div className="summary">
            {stateCounts(f.aircraft).map(({ state, n }) => (
              <div key={state} className={`summary-cell ${n > 0 && state !== "ready" ? "has" : ""}`}>
                <span className="summary-n num">{n}</span>
                <StateChip state={state} />
              </div>
            ))}
            <p className="summary-note">
              <Icon name="info" size={14} />
              The server sees closed flights only, so aircraft in the air are not shown as flying here. Maintenance is recorded at the stations.
            </p>
          </div>

          <section className="card">
            <table className="table">
              <thead>
                <tr>
                  <th>Aircraft</th>
                  <th>State</th>
                  <th className="r">Flight hours</th>
                  <th className="r">Flights</th>
                  <th>Last flight</th>
                  <th>Last FlightLens</th>
                  <th aria-label="Expand" />
                </tr>
              </thead>
              <tbody>
                {f.aircraft.length === 0 && (
                  <tr>
                    <td colSpan={7} className="empty">
                      No flights have reached the server yet.
                    </td>
                  </tr>
                )}
                {f.aircraft.map((a) => {
                  const isOpen = open === a.name;
                  return (
                    <Fragment key={a.name}>
                      <tr className={`clickable ${isOpen ? "is-open" : ""}`} onClick={() => setOpen(isOpen ? null : a.name)}>
                        <td>
                          <strong>{a.name}</strong>
                          {a.reasons.length > 0 && !isOpen && <div className="row-reason">{a.reasons[0]}</div>}
                        </td>
                        <td>
                          <StateChip state={a.state} />
                        </td>
                        <td className="r num">{a.hours.toFixed(1)}</td>
                        <td className="r num">{a.flights}</td>
                        <td title={utc(a.last_flight_utc_ms)}>{ago(a.last_flight_utc_ms, now)}</td>
                        <td>
                          <Verdict v={a.last_verdict} url={a.last_report_url} />
                        </td>
                        <td className="r">
                          <button className="icon-btn" aria-expanded={isOpen} aria-label={`${isOpen ? "Hide" : "Show"} maintenance for ${a.name}`}>
                            <span className={`chev ${isOpen ? "up" : ""}`}>
                              <Icon name="chevron" size={16} />
                            </span>
                          </button>
                        </td>
                      </tr>
                      {isOpen && (
                        <tr className="detail-row">
                          <td colSpan={7}>
                            <Detail a={a} now={now} />
                          </td>
                        </tr>
                      )}
                    </Fragment>
                  );
                })}
              </tbody>
            </table>
          </section>

          <h2 className="section-title">Batteries</h2>
          <section className="card">
            <table className="table">
              <thead>
                <tr>
                  <th>Battery</th>
                  <th>Cycles</th>
                  <th>Last used</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {f.batteries.length === 0 && (
                  <tr>
                    <td colSpan={4} className="empty">
                      No battery numbers recorded yet. Stations record them in the pre-flight step.
                    </td>
                  </tr>
                )}
                {f.batteries.map((b) => (
                  <tr key={b.id}>
                    <td>
                      <strong>{b.id}</strong>
                    </td>
                    <td className="cycles">
                      <span className="num">
                        {b.cycles} / {b.max_cycles}
                      </span>
                      <span className={`meter ${b.due ? "is-due" : ""}`} aria-hidden="true">
                        <span style={{ width: `${Math.min(100, (100 * b.cycles) / b.max_cycles)}%` }} />
                      </span>
                    </td>
                    <td title={utc(b.last_used_utc_ms)}>{ago(b.last_used_utc_ms, now)}</td>
                    <td className="r">{b.due && <span className="chip st-check">Retire</span>}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </section>
        </>
      )}
    </>
  );
}
