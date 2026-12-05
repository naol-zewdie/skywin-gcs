// Alert banner and alert drawer (UI-01). Every level has its own shape, colour and name.

import { useState } from "react";
import type { Alert } from "../schema/Alert";
import type { LogEntry } from "../schema/LogEntry";
import { bannerAlerts, LEVEL_NAME, utcClock } from "../format";
import { Icon, type IconName } from "./Icon";
import { annotateSI } from "../units";
import { t, tr } from "../i18n";

const LEVEL_ICON: Record<number, IconName> = { 1: "triangle", 2: "diamond", 3: "circle", 4: "info" };

export function LevelIcon({ level, size = 18 }: { level: number; size?: number }) {
  return <Icon name={LEVEL_ICON[level] ?? "info"} size={size} className={`lvl lvl-${level}`} title={t(LEVEL_NAME[level] ?? "Info")} />;
}

export function AlertBanner({ alerts, onAck, canAck }: { alerts: Alert[]; onAck: (id: number) => void; canAck: boolean }) {
  const { top, more } = bannerAlerts(alerts);
  const [raw, setRaw] = useState(false);
  if (!top) return null;
  return (
    <div className={`banner banner-${top.level} ${top.acknowledged ? "acked" : ""}`} role="alert" aria-live="assertive">
      <LevelIcon level={top.level} size={22} />
      <div className="banner-text">
        <p className="banner-title">
          {tr(top.title_tr, top.title)}
          {top.count > 1 && <span className="count">{top.count}×</span>}
          {!top.active && <span className="tag">{t("Cleared")}</span>}
        </p>
        <p className="banner-action">{annotateSI(tr(top.action_tr, top.action))}</p>
        {raw && top.raw && <p className="banner-raw mono">{top.raw}</p>}
      </div>
      {more > 0 && <span className="banner-more">{more} more below</span>}
      {top.raw && (
        <button className="btn ghost" onClick={() => setRaw((r) => !r)}>
          {raw ? t("Hide source") : t("Show source")}
        </button>
      )}
      {!top.acknowledged && canAck && (
        <button className="btn banner-ack" onClick={() => onAck(top.id)}>
          {t("Acknowledge")}
        </button>
      )}
    </div>
  );
}

/** Bottom drawer: one quiet line when nothing is wrong, the full list when opened. */
export function AlertDrawer({ alerts, log, onAck, canAck }: { alerts: Alert[]; log: LogEntry[]; onAck: (id: number) => void; canAck: boolean }) {
  const [open, setOpen] = useState(true);
  const [tab, setTab] = useState<"alerts" | "log">("alerts");
  const [expanded, setExpanded] = useState<number | null>(null);
  const latest = log.length ? log[log.length - 1] : null;
  const worst = alerts.length ? Math.min(...alerts.map((a) => a.level)) : null;

  return (
    <section className={`drawer ${open ? "open" : ""}`} aria-label={t("Alerts and messages")}>
      <header className="drawer-head">
        <div className="drawer-tabs" role="tablist">
          <button role="tab" aria-selected={tab === "alerts"} className={tab === "alerts" ? "on" : ""} onClick={() => { setTab("alerts"); setOpen(true); }}>
            {worst ? <LevelIcon level={worst} size={16} /> : <Icon name="check" size={16} className="t-ok" />}
            {alerts.length === 0 ? t("No alerts") : alerts.length === 1 ? t("1 alert") : t("{n} alerts", { n: alerts.length })}
          </button>
          <button role="tab" aria-selected={tab === "log"} className={tab === "log" ? "on" : ""} onClick={() => { setTab("log"); setOpen(true); }}>
            {t("Messages")}
          </button>
        </div>
        {!open && latest && <span className="drawer-latest">{latest.text}</span>}
        <button className="icon-btn" onClick={() => setOpen((o) => !o)} aria-expanded={open} aria-label={open ? t("Collapse alerts") : t("Expand alerts")}>
          <Icon name={open ? "chevron" : "chevronUp"} />
        </button>
      </header>
      {open && (
        <div className="drawer-body">
          {tab === "alerts" ? (
            <ul className="rows">
              {alerts.length === 0 && <li className="empty">{t("Nothing needs attention. New alerts appear here and in the banner above.")}</li>}
              {alerts.map((a) => (
                <li key={a.id} className={`row lvl-row-${a.level} ${a.acknowledged ? "acked" : ""} ${a.active ? "" : "inactive"}`}>
                  <LevelIcon level={a.level} />
                  <button className="row-main" onClick={() => setExpanded(expanded === a.id ? null : a.id)} aria-expanded={expanded === a.id}>
                    <span className="row-title">
                      {tr(a.title_tr, a.title)}
                      {a.count > 1 && <span className="count">{a.count}×</span>}
                    </span>
                    <span className="row-sub">{annotateSI(tr(a.action_tr, a.action))}</span>
                    {expanded === a.id && a.raw && <span className="row-raw mono">{a.raw}</span>}
                  </button>
                  <time className="row-time num">{utcClock(a.last_utc_ms)}</time>
                  {a.acknowledged ? (
                    <span className="row-ack" title={t("Acknowledged by {who}", { who: a.acknowledged_by ?? "?" })}>
                      <Icon name="check" size={14} /> {a.acknowledged_by}
                    </span>
                  ) : (
                    canAck && (
                      <button className="btn small" onClick={() => onAck(a.id)}>
                        {t("Acknowledge")}
                      </button>
                    )
                  )}
                </li>
              ))}
            </ul>
          ) : (
            <ul className="rows log">
              {log.length === 0 && <li className="empty">{t("No messages yet. Mode changes, arming and aircraft messages are listed here.")}</li>}
              {[...log].reverse().map((l, i) => (
                <li key={i} className={`row lvl-row-${l.level}`}>
                  <LevelIcon level={l.level} size={16} />
                  <span className="row-title">{tr(l.text_tr, l.text)}</span>
                  <time className="row-time num">{utcClock(l.t_utc_ms)}</time>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </section>
  );
}
