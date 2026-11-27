// Top status bar: aircraft, mode, arming, battery, link, GPS, authority holder (section 7).

import type { AircraftState, LinkStatus, SessionInfo } from "@skywin/shared";
import { age, modeLabel, num, staleTitle, utcClock } from "@skywin/shared";

export type Theme = "day" | "night" | "sunlight";

function Item({ label, children, stale, title, tone }: { label: string; children: React.ReactNode; stale?: boolean; title?: string; tone?: string }) {
  return (
    <div className={`sb-item ${stale ? "stale" : ""} ${tone ?? ""}`} title={title}>
      <span className="sb-label">{label}</span>
      <span className="sb-value">{children}</span>
    </div>
  );
}

export function StatusBar({
  aircraft,
  all,
  selected,
  onSelect,
  links,
  session,
  now,
  theme,
  onTheme,
  onLogout,
}: {
  aircraft: AircraftState | null;
  all: AircraftState[];
  selected: number | null;
  onSelect: (id: number) => void;
  links: LinkStatus[];
  session: SessionInfo;
  now: number;
  theme: Theme;
  onTheme: (t: Theme) => void;
  onLogout: () => void;
}) {
  const a = aircraft;
  const link = links.find((l) => l.name === a?.active_link) ?? null;
  const bat = a?.battery_pct ?? null;
  const batTone = bat === null ? "" : bat <= 15 ? "t-crit" : bat <= 30 ? "t-warn" : "";
  const auth = a?.authority;
  const mine = auth && auth.station === session.station && auth.username === session.username;

  return (
    <header className="statusbar">
      <div className="brand">
        <svg viewBox="-16 -16 32 32" width="18" height="18" aria-hidden="true">
          <path d="M0,-14 L9,11 L0,6 L-9,11 Z" fill="currentColor" />
        </svg>
        Skywin
      </div>

      <select className="sb-aircraft" value={selected ?? ""} onChange={(e) => onSelect(Number(e.target.value))} aria-label="Aircraft">
        {all.length === 0 && <option value="">No aircraft</option>}
        {all.map((x) => (
          <option key={x.system_id} value={x.system_id}>
            {x.name} {x.connected ? "" : "(lost)"}
          </option>
        ))}
      </select>

      {a ? (
        <>
          <Item label="Mode" stale={a.heartbeat.stale} title={staleTitle(a.heartbeat, "Heartbeat")}>
            {modeLabel(a.mode)}
          </Item>
          <Item label="State" stale={a.heartbeat.stale}>
            <span className={`pill ${a.armed ? "armed" : "disarmed"}`}>{a.armed === null ? "—" : a.armed ? "● ARMED" : "○ DISARMED"}</span>
          </Item>
          <Item label="Battery" stale={a.battery.stale} title={staleTitle(a.battery, "Battery")} tone={batTone}>
            <span className="mono">{num(bat, 0, "%")}</span> <span className="mono dim">{num(a.battery_v, 1, "V")}</span>
          </Item>
          <Item label="Link" tone={link?.state === "down" ? "t-crit" : link?.state === "degraded" ? "t-warn" : ""} title={link ? `${link.kind} · loss ${num(link.loss_pct, 0, "%")} · RTT ${num(link.latency_ms, 0, "ms")}` : "No link reaches the aircraft"}>
            {link ? (
              <>
                <span className={`dot ${link.state}`} aria-hidden="true" />
                {link.name}
                {link.role === "backup" && <span className="tag">backup</span>} <span className="mono dim">{num(link.loss_pct, 0, "%")}</span>
              </>
            ) : (
              <span className="t-crit">none</span>
            )}
          </Item>
          <Item label="GPS" stale={a.gps.stale} tone={a.gps_fix_ok === false ? "t-warn" : ""} title={staleTitle(a.gps, "GPS")}>
            <span className="mono">
              {a.gps_fix?.replace("_FIX", "") ?? "—"} · {a.satellites ?? "—"}
            </span>
          </Item>
          <Item label="Authority" tone={auth?.disconnected ? "t-warn" : ""}>
            {auth ? (
              <>
                <span className="mono">{auth.station}</span>
                {mine ? <span className="tag you">you</span> : <span className="dim"> {auth.username}</span>}
                {auth.disconnected && <span className="dim"> · reconnecting {age(auth.grace_left_ms)}</span>}
              </>
            ) : (
              <span className="dim">nobody</span>
            )}
          </Item>
        </>
      ) : (
        <span className="dim">Waiting for an aircraft on {links.map((l) => l.name).join(", ") || "any link"}…</span>
      )}

      <div className="sb-right">
        <span className="mono sb-clock" title="UTC">{utcClock(now)}</span>
        <div className="seg" role="radiogroup" aria-label="Theme">
          {(["day", "night", "sunlight"] as Theme[]).map((t) => (
            <button key={t} role="radio" aria-checked={theme === t} className={theme === t ? "on" : ""} onClick={() => onTheme(t)}>
              {t === "sunlight" ? "Sun" : t[0].toUpperCase() + t.slice(1)}
            </button>
          ))}
        </div>
        <div className="sb-user" title={session.roles.join(" + ")}>
          <span>{session.display_name}</span>
          <span className="mono dim">{session.station}</span>
        </div>
        <button className="btn small" onClick={onLogout}>
          Log out
        </button>
      </div>
    </header>
  );
}
