// "What happens next" (UI-02): PX4's own failsafe outcomes for this aircraft, right now.
// Unknown is shown as unknown; a configured outcome that deserves attention is flagged.

import { useState } from "react";
import type { FailsafeEvent, MissionProgress, WhatNext } from "@skywin/shared";
import { t, tk, tr, annotateSI, Icon, type IconName, type Text } from "@skywin/shared";

const EVENT: Record<FailsafeEvent, { label: string; icon: IconName }> = {
  link_loss: { label: tk("Link lost"), icon: "signal" },
  low_battery: { label: tk("Low battery"), icon: "battery" },
  geofence: { label: tk("Geofence"), icon: "route" },
  rc_loss: { label: tk("RC lost"), icon: "satellite" },
};

// The event is named in the row's label, so its name is left out of the line: the core's
// "Link lost now: {what}." shows as "{what}." under "Link lost".
const SHORT: Record<string, string> = {
  "Link lost now: {what}.": tk("{what}."),
  "RC lost: {what}.": tk("{what}."),
  "Geofence: {where}. On breach PX4 will {what}.": tk("{where}. On breach PX4 will {what}."),
  "Low battery: PX4 only warns at {low} and {crit}; it will not return or land by itself.": tk("PX4 only warns at {low} and {crit}; it will not return or land by itself."),
};

function line(w: WhatNext): string {
  const x: Text = w.text_tr?.tpl && SHORT[w.text_tr.tpl] ? { ...w.text_tr, tpl: SHORT[w.text_tr.tpl] } : w.text_tr;
  return annotateSI(tr(x, w.text));
}

export function WhatNextPanel({ items }: { items: WhatNext[] }) {
  const [open, setOpen] = useState<FailsafeEvent | null>(null);
  if (items.length === 0) return null;
  return (
    <section className="rail-section whatnext" aria-label={t("What happens next")}>
      <h3>{t("If something fails now")}</h3>
      <ul>
        {items.map((w) => (
          <li key={w.event} className={!w.known ? "is-unknown" : w.caution ? "is-caution" : ""}>
            <button className="wn-row" onClick={() => setOpen(open === w.event ? null : w.event)} aria-expanded={open === w.event}>
              <Icon name={EVENT[w.event].icon} size={18} />
              <span className="wn-text">
                <strong>{t(EVENT[w.event].label)}</strong>
                <span>{line(w)}</span>
              </span>
              {!w.known ? <Icon name="circle" size={16} title={t("Unknown")} /> : w.caution ? <Icon name="diamond" size={16} title={t("Check this")} /> : null}
            </button>
            {open === w.event && <p className="wn-source">{w.source || t("No parameters read yet")}</p>}
          </li>
        ))}
      </ul>
      <p className="wn-foot">{t("From PX4’s own failsafe parameters. Tap a line to see them.")}</p>
    </section>
  );
}

function minSec(s: number): string {
  const m = Math.floor(s / 60);
  return m > 0 ? t("{m} min {s} s", { m, s: Math.round(s - m * 60) }) : t("{s} s", { s: Math.round(s) });
}

export function SurveyProgress({ p, name }: { p: MissionProgress; name: string }) {
  return (
    <section className="rail-section progress" aria-label={t("Mission progress")}>
      <div className="section-head">
        <h3>{name}</h3>
        <span className="num pct">{p.percent.toFixed(0)}%</span>
      </div>
      <div className="bar" role="progressbar" aria-valuenow={Math.round(p.percent)} aria-valuemin={0} aria-valuemax={100}>
        <span style={{ width: `${Math.min(100, p.percent)}%` }} />
      </div>
      <dl className="facts">
        {p.lines_total != null && (
          <div>
            <dt>{t("Lines")}</dt>
            <dd className="num">
              {t("{done} of {total}", { done: p.lines_done ?? 0, total: p.lines_total ?? "?" })}
            </dd>
          </div>
        )}
        {p.photos_planned != null && (
          <div>
            <dt>{t("Photos")}</dt>
            <dd className="num">
              {t("{done} of ~{total}", { done: p.photos ?? 0, total: p.photos_planned })}
            </dd>
          </div>
        )}
        <div>
          <dt>{t("Finish in")}</dt>
          <dd className="num">{p.eta_s != null ? minSec(p.eta_s) : "—"}</dd>
        </div>
        <div>
          <dt>{t("Battery at finish")}</dt>
          <dd className={`num ${p.battery_at_finish_pct != null && p.battery_at_finish_pct < 25 ? "t-warn" : ""}`}>
            {p.battery_at_finish_pct != null ? `${Math.max(0, p.battery_at_finish_pct).toFixed(0)}%` : "after 1 min"}
          </dd>
        </div>
      </dl>
    </section>
  );
}
