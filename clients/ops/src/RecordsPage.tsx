// Mission records from every station (DP-01, DP-02): list with filters, and one record's
// detail with its FlightLens analysis and flight log.

import { useState } from "react";
import { Icon } from "@skywin/shared/src/components/Icon";
import { DASH } from "@skywin/shared/src/format";
import { t, tk } from "@skywin/shared/src/i18n";
import type { OpsApi, RecordDetail, RecordRow } from "./api";
import { bytes, duration, flightlensLine, OUTCOME_LABEL, utc } from "./model";
import { PageHead } from "./PageHead";
import { useLoad, useNow } from "./useLoad";
import { go } from "./App";
import { Verdict } from "./FleetPage";

const DOWNLOADING = "downloading";

function Outcome({ o }: { o: RecordRow["outcome"] }) {
  if (!o) return <span className="dim">{DASH}</span>;
  return <span className={`chip ${o === "completed" ? "st-ready" : o === "aborted" ? "st-flying" : "st-check"}`}>{OUTCOME_LABEL[o] ? t(OUTCOME_LABEL[o]) : o}</span>;
}

function Fact({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div>
      <dt>{t(label)}</dt>
      <dd>{children}</dd>
    </div>
  );
}

function Detail({ api, id, filters }: { api: OpsApi; id: string; filters: Record<string, string | null> }) {
  const load = useLoad<RecordDetail>(() => api.record(id), [api, id], 0);
  const [dl, setDl] = useState<string | null>(null);
  const close = () => go("records", null, filters);
  const d = load.data;
  const r = d?.record;
  const overrides = r?.overrides.length ?? 0;
  const fl = r?.log;

  const download = async () => {
    setDl(DOWNLOADING);
    try {
      await api.downloadLog(id);
      setDl(null);
    } catch (e) {
      setDl(e instanceof Error ? e.message : String(e));
    }
  };

  return (
    <aside className="panel" aria-label={t("Record {id}", { id })}>
      <header className="panel-head">
        <div>
          <h2>{r ? r.aircraft_name : id}</h2>
          <small className="dim mono">{id}</small>
        </div>
        <button className="icon-btn" onClick={close} aria-label={t("Close record")}>
          <Icon name="x" size={16} />
        </button>
      </header>
      {load.error && <p className="panel-error">{load.error}</p>}
      {!r && !load.error && <p className="dim">{t("Loading…")}</p>}
      {r && d && (
        <div className="panel-body">
          <dl className="facts2">
            <Fact label={tk("Outcome")}>
              <Outcome o={r.outcome} />
              {r.outcome_reason && <div className="dim small">{r.outcome_reason}</div>}
            </Fact>
            <Fact label={tk("Flight time")}>{duration(r.flight_duration_s)}</Fact>
            <Fact label={tk("Take-off")}>{utc(r.takeoff_utc_ms)}</Fact>
            <Fact label={tk("Landing")}>{utc(r.landing_utc_ms)}</Fact>
            <Fact label={tk("Station")}>{r.station}</Fact>
            <Fact label={tk("Procedure")}>
              {t(r.procedure_name)} <span className="dim">v{r.procedure_version}</span>
            </Fact>
            <Fact label={tk("Batteries")}>{r.batteries.length ? r.batteries.join(", ") : DASH}</Fact>
            <Fact label={tk("Software")}>{r.core_version}</Fact>
          </dl>

          <h3>FlightLens</h3>
          {fl ? (
            <dl className="facts2">
              <Fact label={tk("Verdict")}>
                <Verdict v={fl.verdict} url={fl.report_url} />
                {!fl.verdict && <span className="dim">{fl.state === "failed" ? t("Failed: {error}", { error: fl.last_error ?? t("unknown error") }) : t("Not analysed yet")}</span>}
              </Fact>
              <Fact label={tk("Score")}>{fl.score ?? DASH}</Fact>
              <Fact label={tk("Problems")}>{fl.problems ?? DASH}</Fact>
              <Fact label={tk("Attention")}>{fl.attentions ?? DASH}</Fact>
            </dl>
          ) : (
            <p className="dim">{t("No flight log was queued for FlightLens on this flight.")}</p>
          )}

          <h3>{t("Flight log")}</h3>
          {d.log_file ? (
            <div className="log-file">
              <div>
                <div>{bytes(d.log_file.size_bytes)}</div>
                <small className="dim mono" title={t("SHA-256, checked on arrival")}>
                  {d.log_file.sha256.slice(0, 16)}…
                </small>
              </div>
              <button className="btn small" onClick={download} disabled={dl === DOWNLOADING}>
                {t("Download .tlog")}
              </button>
            </div>
          ) : (
            <p className="dim">{fl ? t("Not received yet. The station sends it when it can reach the server.") : t("None for this flight.")}</p>
          )}
          {dl === DOWNLOADING && <p className="dim">{t("Downloading…")}</p>}
          {dl && dl !== DOWNLOADING && <p className="panel-error">{dl}</p>}

          <h3>{t("Crew")}</h3>
          <ul className="plain">
            {r.crew.map((c) => (
              <li key={c}>{c}</li>
            ))}
          </ul>

          <h3>
            {t("Checklist")} <span className="count">{r.steps.length}</span>
          </h3>
          {overrides > 0 ? (
            <ul className="plain warn">
              {r.overrides.map((s) => (
                <li key={s.id}>
                  {t("Overridden: {step}", { step: t(s.text) })}
                  {s.override_reason && <span className="dim"> · {s.override_reason}</span>}
                </li>
              ))}
            </ul>
          ) : (
            <p className="dim">{t("No steps overridden.")}</p>
          )}

          <h3>
            {t("Alerts")} <span className="count">{r.alerts.length}</span>
          </h3>
          {r.alerts.length ? (
            <ul className="events">
              {r.alerts.map((a, i) => (
                <li key={i}>
                  <span className="dim num">{utc(a.t_utc_ms).slice(11, 16)}</span>
                  {a.text}
                </li>
              ))}
            </ul>
          ) : (
            <p className="dim">{t("None.")}</p>
          )}

          <h3>
            {t("Commands")} <span className="count">{r.commands.length}</span>
          </h3>
          {r.commands.length ? (
            <ul className="events">
              {r.commands.map((c, i) => (
                <li key={i}>
                  <span className="dim num">{utc(c.t_utc_ms).slice(11, 16)}</span>
                  {c.text}
                </li>
              ))}
            </ul>
          ) : (
            <p className="dim">{t("None.")}</p>
          )}
          <p className="dim small">{t("Received by the server {time}. Closed records cannot be changed.", { time: utc(d.received_utc_ms) })}</p>
        </div>
      )}
    </aside>
  );
}

export function RecordsPage({ api, selected, station, aircraft }: { api: OpsApi; selected: string | null; station: string | null; aircraft: string | null }) {
  const now = useNow();
  const load = useLoad(() => api.records({ station: station ?? undefined, aircraft: aircraft ?? undefined }), [api, station, aircraft]);
  const stations = useLoad(() => api.stations(), [api], 0);
  const fleet = useLoad(() => api.fleet(), [api], 0);
  const fl = useLoad(() => api.flightlens(), [api]);
  const flLine = flightlensLine(fl.data);
  const filters = { station, aircraft };
  const set = (k: "station" | "aircraft", v: string) => go("records", selected, { ...filters, [k]: v || null });
  const rows = load.data;

  return (
    <div className={`with-panel ${selected ? "has-panel" : ""}`}>
      <div className="with-panel-main">
        <PageHead title={tk("Records")} sub={t("Closed mission records from every station, newest first.")} load={load} now={now}>
          <select className="select" value={station ?? ""} onChange={(e) => set("station", e.target.value)} aria-label={t("Station")}>
            <option value="">{t("All stations")}</option>
            {stations.data?.map((s) => (
              <option key={s.name}>{s.name}</option>
            ))}
          </select>
          <select className="select" value={aircraft ?? ""} onChange={(e) => set("aircraft", e.target.value)} aria-label={t("Aircraft")}>
            <option value="">{t("All aircraft")}</option>
            {fleet.data?.aircraft.map((a) => (
              <option key={a.name}>{a.name}</option>
            ))}
          </select>
        </PageHead>
        {flLine && (
          <p className={`callout ${flLine.warn ? "warn" : "ok"}`}>
            <Icon name={flLine.warn ? "alert" : "info"} size={16} />
            {flLine.text}
          </p>
        )}
        {rows && (
          <section className="card">
            <table className="table">
              <thead>
                <tr>
                  <th>{t("Closed")}</th>
                  <th>{t("Aircraft")}</th>
                  <th>{t("Station")}</th>
                  <th className="r">{t("Flight")}</th>
                  <th>{t("Outcome")}</th>
                  <th>{t("FlightLens")}</th>
                  <th>{t("Log")}</th>
                </tr>
              </thead>
              <tbody>
                {rows.length === 0 && (
                  <tr>
                    <td colSpan={7} className="empty">
                      {station || aircraft ? t("No records match these filters.") : t("No records have reached the server yet.")}
                    </td>
                  </tr>
                )}
                {rows.map((r) => (
                  <tr key={r.id} className={`clickable ${selected === r.id ? "is-open" : ""}`} onClick={() => go("records", r.id, filters)}>
                    <td className="num">{utc(r.closed_utc_ms)}</td>
                    <td>
                      <strong>{r.aircraft_name}</strong>
                    </td>
                    <td>{r.station}</td>
                    <td className="r num">{r.takeoff_utc_ms === null ? <span className="dim">{t("no take-off")}</span> : duration(r.flight_s)}</td>
                    <td>
                      <Outcome o={r.outcome} />
                    </td>
                    <td>{r.verdict ? <Verdict v={r.verdict} /> : <span className="dim">{r.analysis_state === "failed" ? t("Failed") : r.analysis_state ? t("Pending") : DASH}</span>}</td>
                    <td>{r.has_log ? <Icon name="check" size={14} /> : <span className="dim">{DASH}</span>}</td>
                  </tr>
                ))}
              </tbody>
            </table>
            {rows.length === 500 && <p className="dim small table-foot">{t("Showing the newest 500. Filter by station or aircraft to see older records.")}</p>}
          </section>
        )}
      </div>
      {selected && <Detail api={api} id={selected} filters={filters} />}
    </div>
  );
}
