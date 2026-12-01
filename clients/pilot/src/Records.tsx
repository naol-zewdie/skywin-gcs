// Mission records (DP-01): the list, and the post-flight summary of one record.

import type { OpsSyncStatus, RecordListItem, RecordSummary } from "@skywin/shared";
import { Icon, age, distance, utcClock } from "@skywin/shared";

function date(ms: number): string {
  return new Date(ms).toISOString().slice(0, 10);
}

function duration(s: number | null): string {
  if (s == null) return "—";
  const m = Math.floor(s / 60);
  return `${m} min ${Math.round(s - m * 60)} s`;
}

const OUTCOME: Record<string, string> = { completed: "Completed", partial: "Partial", aborted: "Aborted" };
const VERDICT: Record<string, string> = { healthy: "Healthy", attention: "Attention", problem: "Problem", insufficient_data: "Not enough data" };
const SYNC: Record<string, string> = {
  queued: "Waiting to send to FlightLens",
  analysing: "FlightLens is analysing",
  done: "Analysed by FlightLens",
  failed: "FlightLens could not analyse it",
};

/** One line on how far this station's records have reached the operations server. */
export function opsLine(o: OpsSyncStatus, now: number): { tone: "ok" | "warn" | "dim"; text: string } {
  const waiting = o.pending_records > 0 ? `${o.pending_records} record${o.pending_records === 1 ? "" : "s"} waiting` : null;
  if (o.reachable === null) return { tone: "dim", text: "Operations server: first sync pending" };
  if (!o.reachable) {
    const since = o.last_ok_utc_ms !== null ? `, last sync ${age(now - o.last_ok_utc_ms)} ago` : "";
    return { tone: "warn", text: `Operations server not reachable${since}. ${waiting ?? "Nothing waiting"}; sent automatically when it is back.` };
  }
  if (o.last_error) return { tone: "warn", text: `Operations server refused something: ${o.last_error}` };
  if (o.pending_records > 0) return { tone: "dim", text: `Operations server: sending ${o.pending_records} record${o.pending_records === 1 ? "" : "s"}…` };
  if (o.audit_behind) return { tone: "dim", text: "Operations server: sending the audit log…" };
  if (o.audit_behind === null) return { tone: "dim", text: "Operations server: checking the audit log…" };
  return { tone: "ok", text: "Operations server: up to date" };
}

export function RecordList({
  records,
  ops,
  onOpen,
  onRefresh,
}: {
  records: RecordListItem[] | null;
  ops?: OpsSyncStatus | null;
  onOpen: (id: string) => void;
  onRefresh: () => void;
}) {
  const line = ops ? opsLine(ops, Date.now()) : null;
  return (
    <section className="rail-section">
      <div className="section-head">
        <h3>Mission records</h3>
        <button className="btn small" onClick={onRefresh}>
          Refresh
        </button>
      </div>
      {line && (
        <p className={`ops-line ${line.tone}`} role="status" title={ops?.url}>
          <Icon name={line.tone === "ok" ? "check" : line.tone === "warn" ? "triangle" : "signal"} size={14} />
          <span>{line.text}</span>
        </p>
      )}
      {records === null ? (
        <p className="dim small">Loading…</p>
      ) : records.length === 0 ? (
        <p className="dim small">No records yet. Starting a checklist creates one.</p>
      ) : (
        <ul className="record-list">
          {records.map((r) => (
            <li key={r.id}>
              <button onClick={() => onOpen(r.id)}>
                <span className="rec-title">
                  {r.mission_name ?? "No mission"}, {r.aircraft_name}
                </span>
                <span className="rec-meta num">
                  {date(r.started_utc_ms)} {utcClock(r.started_utc_ms)}
                </span>
                <span className="rec-tags">
                  <span className={`tag ${r.outcome === "completed" ? "tag-ok" : r.outcome ? "" : "tag-open"}`}>{r.outcome ? OUTCOME[r.outcome] : "Open"}</span>
                  {r.verdict && <span className={`tag verdict v-${r.verdict}`}>{VERDICT[r.verdict] ?? r.verdict}</span>}
                  {!r.verdict && r.sync && r.sync !== "done" && <span className="tag">{r.sync === "queued" ? "Log queued" : r.sync === "analysing" ? "Analysing" : "Log failed"}</span>}
                  {r.overrides > 0 && (
                    <span className="tag tag-crit">
                      {r.overrides} override{r.overrides === 1 ? "" : "s"}
                    </span>
                  )}
                </span>
              </button>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

export function RecordView({ r, onClose }: { r: RecordSummary; onClose: () => void }) {
  return (
    <div className="modal-backdrop" role="presentation" onClick={onClose}>
      <div className="modal record" role="dialog" aria-modal="true" aria-labelledby="record-title" onClick={(e) => e.stopPropagation()}>
        <div className="modal-head">
          <h2 id="record-title">{r.mission?.template_name ?? "Flight"}, {r.aircraft_name}</h2>
          <button className="icon-btn" onClick={onClose} aria-label="Close">
            <Icon name="x" />
          </button>
        </div>
        <p className="record-sub">
          {r.outcome ? `${OUTCOME[r.outcome]}${r.outcome_reason ? `: ${r.outcome_reason}` : ""}` : "Still open"}
          {r.closed_by && <>. Closed by {r.closed_by}</>}.
        </p>

        <dl className="facts wide">
          <div>
            <dt>Take-off</dt>
            <dd className="num">{r.takeoff_utc_ms ? utcClock(r.takeoff_utc_ms) : "—"}</dd>
          </div>
          <div>
            <dt>Landing</dt>
            <dd className="num">{r.landing_utc_ms ? utcClock(r.landing_utc_ms) : "—"}</dd>
          </div>
          <div>
            <dt>Flight time</dt>
            <dd className="num">{duration(r.flight_duration_s)}</dd>
          </div>
          <div>
            <dt>Planned distance</dt>
            <dd className="num">{r.mission ? distance(r.mission.length_m) : "—"}</dd>
          </div>
        </dl>

        {r.log && (
          <section className="record-block flightlens">
            <h3>FlightLens</h3>
            <p className={`fl-state fl-${r.log.state}`}>
              {r.log.state === "done" && r.log.verdict ? (
                <>
                  <span className={`verdict v-${r.log.verdict}`}>{VERDICT[r.log.verdict] ?? r.log.verdict}</span>
                  {r.log.score != null && <span className="num"> score {r.log.score}</span>}
                  {r.log.problems != null && (
                    <span className="dim">
                      , {r.log.problems} problems, {r.log.attentions} to check
                    </span>
                  )}
                  {r.log.report_url && (
                    <>
                      {" "}
                      <a href={r.log.report_url} target="_blank" rel="noreferrer">
                        Open the report
                      </a>
                    </>
                  )}
                </>
              ) : (
                <>
                  {SYNC[r.log.state]}
                  {r.log.last_error && <span className="dim">. {r.log.last_error}</span>}
                </>
              )}
            </p>
            <p className="record-foot">
              Flight log {r.log.path}, {(r.log.size_bytes / 1024).toFixed(0)} KB, SHA-256 {r.log.sha256.slice(0, 16)}…
            </p>
          </section>
        )}

        {r.batteries.length > 0 && <p className="record-sub">Battery {r.batteries.join(", ")}.</p>}

        {r.overrides.length > 0 && (
          <section className="record-block overrides">
            <h3>Overrides</h3>
            <ul>
              {r.overrides.map((s) => (
                <li key={s.id}>
                  <Icon name="triangle" size={16} />
                  <div>
                    <strong>{s.text}</strong>
                    <span>
                      {s.override_reason}, by {s.by}
                    </span>
                  </div>
                </li>
              ))}
            </ul>
          </section>
        )}

        <section className="record-block">
          <h3>Crew</h3>
          <ul className="plain">
            {r.crew.map((c) => (
              <li key={c}>{c}</li>
            ))}
          </ul>
        </section>

        <section className="record-block">
          <h3>Checklist</h3>
          <ul className="record-steps">
            {r.steps.map((s) => (
              <li key={s.id} className={`step-${s.status}`}>
                <Icon name={s.status === "passed" ? "check" : s.status === "overridden" ? "triangle" : s.status === "failed" ? "x" : "circle"} size={14} />
                <span>{s.text}</span>
                {s.value != null && (
                  <span className="num dim">
                    {s.value} {s.unit}
                  </span>
                )}
              </li>
            ))}
          </ul>
        </section>

        <section className="record-block">
          <h3>Commands and alerts</h3>
          <ul className="timeline">
            {[...r.commands, ...r.alerts]
              .sort((x, y) => x.t_utc_ms - y.t_utc_ms)
              .map((e, i) => (
                <li key={i} className={`ev-${e.kind}`}>
                  <time className="num">{utcClock(e.t_utc_ms)}</time>
                  <span>{e.text}</span>
                </li>
              ))}
          </ul>
        </section>

        <p className="record-foot">
          Record {r.id}. Core {r.core_version}, station {r.station}. Procedure {r.procedure_name} version {r.procedure_version}.
          {r.tlog && <> Telemetry log for FlightLens: {r.tlog}</>}
        </p>
      </div>
    </div>
  );
}
