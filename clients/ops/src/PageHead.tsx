import type { ReactNode } from "react";
import { Icon } from "@skywin/shared/src/components/Icon";
import type { Load } from "./useLoad";
import { ago } from "./model";
import { t } from "@skywin/shared/src/i18n";

/** Page title, how fresh the data is, and a refresh button. */
export function PageHead({ title, sub, load, now, children }: { title: string; sub?: ReactNode; load: Load<unknown>; now: number; children?: ReactNode }) {
  return (
    <header className="page-head">
      <div>
        <h1>{t(title)}</h1>
        {sub && <p className="page-sub">{sub}</p>}
      </div>
      <div className="page-tools">
        {children}
        <span className={`fresh ${load.error ? "is-error" : ""}`} title={load.error ?? undefined}>
          {load.error ? (
            <>
              <Icon name="alert" size={14} />
              {load.at ? t("Couldn't refresh · showing data from {age}", { age: ago(load.at, now) }) : load.error}
            </>
          ) : load.loading && !load.at ? (
            t("Loading…")
          ) : (
            t("Updated {age}", { age: ago(load.at, now) })
          )}
        </span>
        <button className="btn small" onClick={load.reload} disabled={load.loading}>
          {t("Refresh")}
        </button>
      </div>
    </header>
  );
}
