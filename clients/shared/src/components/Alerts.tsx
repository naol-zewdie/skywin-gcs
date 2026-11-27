// Alert banner and alert list (UI-01). Shape + text + colour for every level, never colour alone.

import { useState } from "react";
import type { Alert } from "../schema/Alert";
import type { LogEntry } from "../schema/LogEntry";
import { bannerAlerts, LEVEL_NAME, utcClock } from "../format";

export function LevelIcon({ level }: { level: number }) {
  const label = LEVEL_NAME[level] ?? "Info";
  const shape =
    level === 1 ? <path d="M8 1.5 15 14.5H1z" /> : level === 2 ? <path d="M8 1 15 8 8 15 1 8z" /> : level === 3 ? <circle cx="8" cy="8" r="6" /> : <rect x="3" y="3" width="10" height="10" rx="2" />;
  return (
    <svg className={`lvl lvl-${level}`} viewBox="0 0 16 16" width="14" height="14" role="img" aria-label={label}>
      {shape}
    </svg>
  );
}

export function AlertBanner({ alerts, onAck, canAck }: { alerts: Alert[]; onAck: (id: number) => void; canAck: boolean }) {
  const { top, more } = bannerAlerts(alerts);
  const [raw, setRaw] = useState(false);
  if (!top) return null;
  return (
    <div className={`banner banner-${top.level} ${top.acknowledged ? "acked" : ""}`} role="alert" aria-live="assertive">
      <LevelIcon level={top.level} />
      <div className="banner-text">
        <div className="banner-title">
          <span className="banner-level">{LEVEL_NAME[top.level]}</span>
          {top.title}
          {top.count > 1 && <span className="count">×{top.count}</span>}
          {!top.active && <span className="cleared">cleared</span>}
        </div>
        <div className="banner-action">{top.action}</div>
        {raw && top.raw && <div className="banner-raw mono">{top.raw}</div>}
      </div>
      {more > 0 && <span className="banner-more">+{more} more</span>}
      {top.raw && (
        <button className="btn ghost" onClick={() => setRaw((r) => !r)}>
          {raw ? "Hide source" : "Source"}
        </button>
      )}
      {!top.acknowledged && canAck && (
        <button className="btn banner-ack" onClick={() => onAck(top.id)}>
          Acknowledge
        </button>
      )}
    </div>
  );
}

export function AlertList({ alerts, log, onAck, canAck }: { alerts: Alert[]; log: LogEntry[]; onAck: (id: number) => void; canAck: boolean }) {
  const [tab, setTab] = useState<"alerts" | "log">("alerts");
  const [open, setOpen] = useState<number | null>(null);
  return (
    <section className="panel alert-list">
      <header className="panel-head tabs" role="tablist">
        <button role="tab" aria-selected={tab === "alerts"} className={tab === "alerts" ? "on" : ""} onClick={() => setTab("alerts")}>
          Alerts <span className="badge">{alerts.length}</span>
        </button>
        <button role="tab" aria-selected={tab === "log"} className={tab === "log" ? "on" : ""} onClick={() => setTab("log")}>
          Messages
        </button>
      </header>
      {tab === "alerts" ? (
        <ul className="rows">
          {alerts.length === 0 && <li className="empty">No active alerts</li>}
          {alerts.map((a) => (
            <li key={a.id} className={`row lvl-row-${a.level} ${a.acknowledged ? "acked" : ""} ${a.active ? "" : "inactive"}`}>
              <LevelIcon level={a.level} />
              <button className="row-main" onClick={() => setOpen(open === a.id ? null : a.id)} aria-expanded={open === a.id}>
                <span className="row-title">
                  {a.title}
                  {a.count > 1 && <span className="count">×{a.count}</span>}
                </span>
                <span className="row-sub">{a.action}</span>
                {open === a.id && a.raw && <span className="row-raw mono">{a.raw}</span>}
              </button>
              <span className="row-time mono">{utcClock(a.last_utc_ms)}</span>
              {a.acknowledged ? (
                <span className="row-ack" title={`Acknowledged by ${a.acknowledged_by ?? "?"}`}>✓ {a.acknowledged_by}</span>
              ) : (
                canAck && (
                  <button className="btn small" onClick={() => onAck(a.id)}>
                    Ack
                  </button>
                )
              )}
            </li>
          ))}
        </ul>
      ) : (
        <ul className="rows log">
          {log.length === 0 && <li className="empty">No messages yet</li>}
          {[...log].reverse().map((l, i) => (
            <li key={i} className={`row lvl-row-${l.level}`}>
              <LevelIcon level={l.level} />
              <span className="row-title">{l.text}</span>
              <span className="row-time mono">{utcClock(l.t_utc_ms)}</span>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
