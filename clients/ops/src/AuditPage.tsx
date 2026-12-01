// A station's audit log as the server holds it. The server stores an entry only if it continues
// the station's hash chain, so what is shown here is an unbroken copy of the station's log.

import { Fragment, useState } from "react";
import { Icon } from "@skywin/shared/src/components/Icon";
import { DASH } from "@skywin/shared/src/format";
import type { AuditRow, OpsApi } from "./api";
import { auditSummary, kindLabel, utc } from "./model";
import { PageHead } from "./PageHead";
import { useLoad, useNow } from "./useLoad";
import { go } from "./App";

const PAGE = 200;

/** Newest page first: start at max(0, total - PAGE), "Earlier" steps back. */
function useAudit(api: OpsApi, station: string | null, total: number | null) {
  const [from, setFrom] = useState<number | null>(null);
  const start = from ?? Math.max(0, (total ?? 0) - PAGE);
  const load = useLoad<AuditRow[]>(() => (station && total !== null ? api.audit(station, start, PAGE) : Promise.resolve([])), [api, station, start, total !== null], 0);
  return { load, start, setFrom };
}

function Entry({ e }: { e: AuditRow }) {
  const [open, setOpen] = useState(false);
  const refused = e.kind === "login_failed" || (typeof e.detail?.result === "string" && !["accepted", "completed", "ok"].includes(e.detail.result as string));
  return (
    <Fragment>
      <tr className={`clickable ${open ? "is-open" : ""}`} onClick={() => setOpen(!open)}>
        <td className="r num dim">{e.seq}</td>
        <td className="num">{utc(e.t_utc_ms).replace(" UTC", "")}</td>
        <td>
          <span className={refused ? "t-warn" : ""}>{kindLabel(e.kind)}</span>
        </td>
        <td>
          {e.actor.username}
          <span className="dim"> · {e.actor.station || DASH}</span>
        </td>
        <td className="num">{e.aircraft ?? <span className="dim">{DASH}</span>}</td>
        <td className="audit-detail">{auditSummary(e) || <span className="dim">{DASH}</span>}</td>
      </tr>
      {open && (
        <tr className="detail-row">
          <td colSpan={6}>
            <pre className="json">{JSON.stringify(e.detail, null, 2)}</pre>
            <small className="dim mono">
              hash {e.hash.slice(0, 16)}… · previous {e.prev_hash.slice(0, 16)}… · {e.actor.roles} · core {e.core_version}
            </small>
          </td>
        </tr>
      )}
    </Fragment>
  );
}

export function AuditPage({ api, station }: { api: OpsApi; station: string | null }) {
  const now = useNow();
  const stations = useLoad(() => api.stations(), [api], 0);
  const name = station ?? stations.data?.[0]?.name ?? null;
  const total = stations.data?.find((s) => s.name === name)?.audit_entries ?? null;
  const { load, start, setFrom } = useAudit(api, name, total);
  const rows = load.data ? [...load.data].reverse() : null;

  return (
    <>
      <PageHead
        title="Audit log"
        sub="Every sign-in, command, authority change and maintenance action, as recorded at the station. Newest first."
        load={load}
        now={now}
      >
        <select
          className="select"
          value={name ?? ""}
          onChange={(e) => {
            setFrom(null);
            go("audit", e.target.value);
          }}
          aria-label="Station"
        >
          {stations.data?.map((s) => (
            <option key={s.name}>{s.name}</option>
          ))}
        </select>
      </PageHead>
      {name && total !== null && (
        <p className="callout ok">
          <Icon name="lock" size={16} />
          {total} entries from {name}. Each continues the previous entry's hash; the server refuses anything that does not, so this copy is unbroken.
        </p>
      )}
      {stations.data?.length === 0 && <p className="dim">No stations registered yet.</p>}
      {rows && name && (
        <section className="card">
          <table className="table audit">
            <thead>
              <tr>
                <th className="r">#</th>
                <th>Time (UTC)</th>
                <th>What</th>
                <th>Who</th>
                <th>Aircraft</th>
                <th>Detail</th>
              </tr>
            </thead>
            <tbody>
              {rows.length === 0 && (
                <tr>
                  <td colSpan={6} className="empty">
                    Nothing from this station yet.
                  </td>
                </tr>
              )}
              {rows.map((e) => (
                <Entry key={e.seq} e={e} />
              ))}
            </tbody>
          </table>
          <div className="table-foot pager">
            <span className="dim small">
              {rows.length ? `Entries ${start} to ${start + rows.length - 1} of ${total}` : ""}
            </span>
            <span>
              <button className="btn small" disabled={start + PAGE >= (total ?? 0)} onClick={() => setFrom(Math.min(start + PAGE, Math.max(0, (total ?? 0) - PAGE)))}>
                Newer
              </button>
              <button className="btn small" disabled={start === 0} onClick={() => setFrom(Math.max(0, start - PAGE))}>
                Earlier
              </button>
            </span>
          </div>
        </section>
      )}
    </>
  );
}
