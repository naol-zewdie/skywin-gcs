// Field stations known to the server: when each last synced, its software version against the
// server's (plan section 14: the fleet page shows any outdated station), and what it delivered.

import { Icon } from "@skywin/shared/src/components/Icon";
import { DASH } from "@skywin/shared/src/format";
import type { OpsApi } from "./api";
import { ago, stationQuiet, utc, versionState } from "./model";
import { PageHead } from "./PageHead";
import { useLoad, useNow } from "./useLoad";

export function StationsPage({ api }: { api: OpsApi }) {
  const now = useNow();
  const load = useLoad(() => Promise.all([api.stations(), api.fleet().then((f) => f.server_version)]), [api]);
  const [stations, server] = load.data ?? [null, null];
  const outdated = stations?.filter((s) => versionState(s.version, server) === "outdated").length ?? 0;

  return (
    <>
      <PageHead
        title="Stations"
        sub={
          <>
            Field stations registered with <code>skywin-server stations add</code>. Server version <strong>{server ?? DASH}</strong>.
          </>
        }
        load={load}
        now={now}
      />
      {stations && outdated > 0 && (
        <p className="callout warn">
          <Icon name="alert" size={16} />
          {outdated === 1 ? "1 station runs" : `${outdated} stations run`} older software than this server. Update {outdated === 1 ? "it" : "them"} through the normal release process.
        </p>
      )}
      {stations && (
        <section className="card">
          <table className="table">
            <thead>
              <tr>
                <th>Station</th>
                <th>Software</th>
                <th>Last sync</th>
                <th className="r">Records</th>
                <th className="r">Audit entries</th>
                <th>Latest audit entry</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {stations.length === 0 && (
                <tr>
                  <td colSpan={7} className="empty">
                    No stations registered yet.
                  </td>
                </tr>
              )}
              {stations.map((s) => {
                const v = versionState(s.version, server);
                const quiet = stationQuiet(s, now);
                return (
                  <tr key={s.name}>
                    <td>
                      <strong>{s.name}</strong>
                    </td>
                    <td>
                      {s.version ?? <span className="dim">not reported</span>}
                      {v === "outdated" && <span className="chip st-check gap">Outdated</span>}
                    </td>
                    <td title={utc(s.last_seen_utc_ms)} className={quiet ? "t-warn" : ""}>
                      {s.last_seen_utc_ms === null ? "Never" : ago(s.last_seen_utc_ms, now)}
                    </td>
                    <td className="r num">{s.records}</td>
                    <td className="r num">{s.audit_entries}</td>
                    <td title={utc(s.last_audit_utc_ms)}>{ago(s.last_audit_utc_ms, now)}</td>
                    <td className="r">
                      <a className="link-btn" href={`#/audit/${encodeURIComponent(s.name)}`}>
                        Audit log
                      </a>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </section>
      )}
      <p className="dim small">
        Stations push their data whenever they can reach the server and fly without it. A station that has not synced for a day may be switched off, offline, or using a wrong key.
      </p>
    </>
  );
}
