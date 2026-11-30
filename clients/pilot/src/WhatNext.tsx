// "What happens next" (UI-02): PX4's own failsafe outcomes for this aircraft, right now.
// Unknown is shown as unknown; a configured outcome that deserves attention is flagged.

import { useState } from "react";
import type { FailsafeEvent, MissionProgress, WhatNext } from "@skywin/shared";
import { Icon, type IconName } from "@skywin/shared";

const EVENT: Record<FailsafeEvent, { label: string; icon: IconName }> = {
  link_loss: { label: "Link lost", icon: "signal" },
  low_battery: { label: "Low battery", icon: "battery" },
  geofence: { label: "Geofence", icon: "route" },
  rc_loss: { label: "RC lost", icon: "satellite" },
};

export function WhatNextPanel({ items }: { items: WhatNext[] }) {
  const [open, setOpen] = useState<FailsafeEvent | null>(null);
  if (items.length === 0) return null;
  return (
    <section className="rail-section whatnext" aria-label="What happens next">
      <h3>If something fails now</h3>
      <ul>
        {items.map((w) => (
          <li key={w.event} className={!w.known ? "is-unknown" : w.caution ? "is-caution" : ""}>
            <button className="wn-row" onClick={() => setOpen(open === w.event ? null : w.event)} aria-expanded={open === w.event}>
              <Icon name={EVENT[w.event].icon} size={18} />
              <span className="wn-text">
                <strong>{EVENT[w.event].label}</strong>
                <span>{w.text.replace(/^(Link lost now|RC lost|Geofence|Low battery): /, "")}</span>
              </span>
              {!w.known ? <Icon name="circle" size={16} title="Unknown" /> : w.caution ? <Icon name="diamond" size={16} title="Check this" /> : null}
            </button>
            {open === w.event && <p className="wn-source">{w.source || "No parameters read yet"}</p>}
          </li>
        ))}
      </ul>
      <p className="wn-foot">From PX4&rsquo;s own failsafe parameters. Tap a line to see them.</p>
    </section>
  );
}

function minSec(s: number): string {
  const m = Math.floor(s / 60);
  return m > 0 ? `${m} min ${Math.round(s - m * 60)} s` : `${Math.round(s)} s`;
}

export function SurveyProgress({ p, name }: { p: MissionProgress; name: string }) {
  return (
    <section className="rail-section progress" aria-label="Mission progress">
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
            <dt>Lines</dt>
            <dd className="num">
              {p.lines_done} of {p.lines_total}
            </dd>
          </div>
        )}
        {p.photos_planned != null && (
          <div>
            <dt>Photos</dt>
            <dd className="num">
              {p.photos ?? 0} of ~{p.photos_planned}
            </dd>
          </div>
        )}
        <div>
          <dt>Finish in</dt>
          <dd className="num">{p.eta_s != null ? minSec(p.eta_s) : "—"}</dd>
        </div>
        <div>
          <dt>Battery at finish</dt>
          <dd className={`num ${p.battery_at_finish_pct != null && p.battery_at_finish_pct < 25 ? "t-warn" : ""}`}>
            {p.battery_at_finish_pct != null ? `${Math.max(0, p.battery_at_finish_pct).toFixed(0)}%` : "after 1 min"}
          </dd>
        </div>
      </dl>
    </section>
  );
}
