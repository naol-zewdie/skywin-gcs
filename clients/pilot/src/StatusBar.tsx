// Flight strip: the aircraft's state in large readouts, read at a glance (section 7).

import type { AircraftState, LinkStatus, SessionInfo } from "@skywin/shared";
import { AircraftMark, Icon, modeLabel, num, staleTitle, utcClock, age } from "@skywin/shared";

export type Theme = "day" | "night" | "sunlight";

function Readout({ label, children, stale, title, tone }: { label: string; children: React.ReactNode; stale?: boolean; title?: string; tone?: string }) {
  return (
    <div className={`readout ${stale ? "is-stale" : ""} ${tone ?? ""}`} title={title}>
      <span className="readout-label">{label}</span>
      <span className="readout-value">{children}</span>
    </div>
  );
}

const THEMES: { id: Theme; icon: "sun" | "moon" | "bright"; label: string }[] = [
  { id: "day", icon: "sun", label: "Day theme" },
  { id: "night", icon: "moon", label: "Night theme" },
  { id: "sunlight", icon: "bright", label: "Sunlight theme" },
];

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
  sound,
  onSound,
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
  sound: boolean;
  onSound: (on: boolean) => void;
  onLogout: () => void;
}) {
  const a = aircraft;
  const link = links.find((l) => l.name === a?.active_link) ?? null;
  const bat = a?.battery_pct ?? null;
  const batTone = bat === null ? "" : bat <= 15 ? "tone-crit" : bat <= 30 ? "tone-warn" : "";
  const auth = a?.authority;
  const mine = !!auth && auth.station === session.station && auth.username === session.username;

  return (
    <header className="strip">
      <div className="strip-id">
        <span className="brand" aria-label="Skywin">
          <AircraftMark size={18} />
        </span>
        <label className="aircraft-picker">
          <span className="sr-only">Aircraft</span>
          <select value={selected ?? ""} onChange={(e) => onSelect(Number(e.target.value))}>
            {all.length === 0 && <option value="">No aircraft</option>}
            {all.map((x) => (
              <option key={x.system_id} value={x.system_id}>
                {x.name}
                {x.connected ? "" : " (no telemetry)"}
              </option>
            ))}
          </select>
          <Icon name="chevron" size={16} />
        </label>
      </div>

      {a ? (
        <div className="strip-readouts">
          <Readout label="Mode" stale={a.heartbeat.stale} title={staleTitle(a.heartbeat, "Heartbeat")}>
            {modeLabel(a.mode)}
          </Readout>
          <Readout label="Motors" stale={a.heartbeat.stale} tone={a.armed ? "tone-armed" : ""}>
            {a.armed === null ? "—" : a.armed ? (
              <>
                <Icon name="power" size={16} /> Armed
              </>
            ) : (
              "Disarmed"
            )}
          </Readout>
          <Readout label="Battery" stale={a.battery.stale} title={staleTitle(a.battery, "Battery")} tone={batTone}>
            {num(bat, 0)}
            <small>% </small>
            <span className="sub">{num(a.battery_v, 1)} V</span>
          </Readout>
          <Readout
            label="Link"
            tone={!link || link.state === "down" ? "tone-crit" : link.state === "degraded" ? "tone-warn" : ""}
            title={link ? `${link.kind}: loss ${num(link.loss_pct, 0, "%")}, round trip ${num(link.latency_ms, 0, "ms")}` : "No link reaches the aircraft"}
          >
            {link ? (
              <>
                {link.name}
                {link.role === "backup" && <span className="tag">Backup</span>}
                <span className="sub">{num(link.loss_pct, 0)}% loss</span>
              </>
            ) : (
              "None"
            )}
          </Readout>
          <Readout label="GPS" stale={a.gps.stale} tone={a.gps_fix_ok === false ? "tone-warn" : ""} title={staleTitle(a.gps, "GPS")}>
            {a.gps_fix?.replace("_FIX", "").replace("NO", "No fix") ?? "—"}
            <span className="sub">{a.satellites ?? "—"} sats</span>
          </Readout>
          <Readout label="Command authority" tone={auth?.disconnected ? "tone-warn" : ""}>
            {auth ? (
              <>
                {mine ? <Icon name="lock" size={16} /> : <Icon name="lock" size={16} className="dim" />}
                {mine ? "This station" : auth.station}
                {auth.disconnected && <span className="sub">reconnecting, {age(auth.grace_left_ms)} left</span>}
              </>
            ) : (
              <span className="dim">Nobody</span>
            )}
          </Readout>
        </div>
      ) : (
        <p className="strip-waiting">Waiting for an aircraft on {links.map((l) => l.name).join(" or ") || "any link"}</p>
      )}

      <div className="strip-end">
        <time className="clock num" title="Coordinated universal time">
          {utcClock(now)}
        </time>
        <button
          className={`icon-btn ${sound ? "" : "muted"}`}
          onClick={() => onSound(!sound)}
          aria-pressed={sound}
          aria-label={sound ? "Turn alert sounds off" : "Turn alert sounds on"}
          title={sound ? "Alert sounds on" : "Alert sounds off"}
        >
          <Icon name={sound ? "bell" : "bellOff"} />
        </button>
        <div className="theme-switch" role="radiogroup" aria-label="Theme">
          {THEMES.map((t) => (
            <button key={t.id} role="radio" aria-checked={theme === t.id} aria-label={t.label} title={t.label} className={theme === t.id ? "on" : ""} onClick={() => onTheme(t.id)}>
              <Icon name={t.icon} size={16} />
            </button>
          ))}
        </div>
        <div className="user" title={session.roles.join(", ")}>
          <span className="user-name">{session.display_name}</span>
          <span className="user-station">{session.station}</span>
        </div>
        <button className="icon-btn" onClick={onLogout} aria-label="Sign out" title="Sign out">
          <Icon name="logout" />
        </button>
      </div>
    </header>
  );
}
