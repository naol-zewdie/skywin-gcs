// Field stations known to the server: when each last synced, its software version against the
// server's (plan section 14: the fleet page shows any outdated station), and what it delivered.

import { Icon } from "@skywin/shared/src/components/Icon";
import { DASH } from "@skywin/shared/src/format";
import { t, tk } from "@skywin/shared/src/i18n";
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
        title={tk("Stations")}
        sub={
          <>
            {t("Field stations registered with {command}.", { command: "skywin-server stations add" })} {t("Server version {version}.", { version: server ?? DASH })}
          </>
        }
        load={load}
        now={now}
      />
      {stations && outdated > 0 && (
        <p className="callout warn">
          <Icon name="alert" size={16} />
          {outdated === 1
            ? t("1 station runs older software than this server. Update it through the normal release process.")
            : t("{n} stations run older software than this server. Update them through the normal release process.", { n: outdated })}
        </p>
      )}
      {stations && (
        <section className="card">
          <table className="table">
            <thead>
              <tr>
                <th>{t("Station")}</th>
                <th>{t("Software")}</th>
                <th>{t("Last sync")}</th>
                <th className="r">{t("Records")}</th>
                <th className="r">{t("Audit entries")}</th>
                <th>{t("Latest audit entry")}</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {stations.length === 0 && (
                <tr>
                  <td colSpan={7} className="empty">
                    {t("No stations registered yet.")}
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
                      {s.version ?? <span className="dim">{t("not reported")}</span>}
                      {v === "outdated" && <span className="chip st-check gap">{t("Outdated")}</span>}
                    </td>
                    <td title={utc(s.last_seen_utc_ms)} className={quiet ? "t-warn" : ""}>
                      {s.last_seen_utc_ms === null ? t("Never") : ago(s.last_seen_utc_ms, now)}
                    </td>
                    <td className="r num">{s.records}</td>
                    <td className="r num">{s.audit_entries}</td>
                    <td title={utc(s.last_audit_utc_ms)}>{ago(s.last_audit_utc_ms, now)}</td>
                    <td className="r">
                      <a className="link-btn" href={`#/audit/${encodeURIComponent(s.name)}`}>
                        {t("Audit log")}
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
        {t("Stations push their data whenever they can reach the server and fly without it. A station that has not synced for a day may be switched off, offline, or using a wrong key.")}
      </p>
    </>
  );
}
