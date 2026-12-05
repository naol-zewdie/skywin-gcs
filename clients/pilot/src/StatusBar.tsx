// Flight strip: the aircraft's state in large readouts, read at a glance (section 7).

import type { AircraftState, LinkStatus, SessionInfo } from "@skywin/shared";
import { AircraftMark, Icon, modeLabel, num, staleTitle, utcClock, age, setUnitSystem, UNIT_SYSTEMS, useUnitSystem, type UnitSystem, t, useLanguage, tk } from "@skywin/shared";

import { LanguageSelect } from "@skywin/shared/src/components/LanguageSelect";

export type Theme = "day" | "night" | "sunlight";

function Readout({ label, children, stale, title, tone }: { label: string; children: React.ReactNode; stale?: boolean; title?: string; tone?: string }) {
  return (
    <div className={`readout ${stale ? "is-stale" : ""} ${tone ?? ""}`} title={title}>
      <span className="readout-label">{t(label)}</span>
      <span className="readout-value">{children}</span>
    </div>
  );
}

const THEMES: { id: Theme; icon: "sun" | "moon" | "bright"; label: string }[] = [
  { id: "day", icon: "sun", label: tk("Day theme") },
  { id: "night", icon: "moon", label: tk("Night theme") },
  { id: "sunlight", icon: "bright", label: tk("Sunlight theme") },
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
  const units = useUnitSystem();
  useLanguage(); // re-render on a language change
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
          <span className="sr-only">{t("Aircraft")}</span>
          <select value={selected ?? ""} onChange={(e) => onSelect(Number(e.target.value))}>
            {all.length === 0 && <option value="">{t("No aircraft")}</option>}
            {all.map((x) => (
              <option key={x.system_id} value={x.system_id}>
                {x.name}
                {x.connected ? "" : ` (${t("no telemetry")})`}
              </option>
            ))}
          </select>
          <Icon name="chevron" size={16} />
        </label>
      </div>

      {a ? (
        <div className="strip-readouts">
          <Readout label={tk("Mode")} stale={a.heartbeat.stale} title={staleTitle(a.heartbeat, t("Heartbeat"))}>
            {modeLabel(a.mode)}
          </Readout>
          <Readout label={tk("Motors")} stale={a.heartbeat.stale} tone={a.armed ? "tone-armed" : ""}>
            {a.armed === null ? "—" : a.armed ? (
              <>
                <Icon name="power" size={16} /> {t("Armed")}
              </>
            ) : (
              t("Disarmed")
            )}
          </Readout>
          <Readout label={tk("Battery")} stale={a.battery.stale} title={staleTitle(a.battery, t("Battery"))} tone={batTone}>
            {num(bat, 0)}
            <small>% </small>
            <span className="sub">{num(a.battery_v, 1)} V</span>
          </Readout>
          <Readout
            label={tk("Link")}
            tone={!link || link.state === "down" ? "tone-crit" : link.state === "degraded" ? "tone-warn" : ""}
            title={link ? t("{kind}: loss {loss}, round trip {rtt}", { kind: link.kind, loss: num(link.loss_pct, 0, "%"), rtt: num(link.latency_ms, 0, "ms") }) : t("No link reaches the aircraft")}
          >
            {link ? (
              <>
                {link.name}
                {link.role === "backup" && <span className="tag">{t("Backup")}</span>}
                <span className="sub">{t("{pct}% loss", { pct: num(link.loss_pct, 0) })}</span>
              </>
            ) : (
              t("None")
            )}
          </Readout>
          <Readout label={tk("GPS")} stale={a.gps.stale} tone={a.gps_fix_ok === false ? "tone-warn" : ""} title={staleTitle(a.gps, t("GPS"))}>
            {a.gps_fix ? (a.gps_fix.startsWith("NO") ? t("No fix") : a.gps_fix.replace("_FIX", "")) : "—"}
            <span className="sub">{t("{n} sats", { n: a.satellites ?? "—" })}</span>
          </Readout>
          <Readout label={tk("Command authority")} tone={auth?.disconnected ? "tone-warn" : ""}>
            {auth ? (
              <>
                {mine ? <Icon name="lock" size={16} /> : <Icon name="lock" size={16} className="dim" />}
                {mine ? t("This station") : auth.station}
                {auth.disconnected && <span className="sub">{t("reconnecting, {left} left", { left: age(auth.grace_left_ms) })}</span>}
              </>
            ) : (
              <span className="dim">{t("Nobody")}</span>
            )}
          </Readout>
        </div>
      ) : (
        <p className="strip-waiting">{t("Waiting for an aircraft on {links}", { links: links.map((l) => l.name).join(t(" or ")) || t("any link") })}</p>
      )}

      <div className="strip-end">
        <time className="clock num" title={t("Coordinated universal time")}>
          {utcClock(now)}
        </time>
        <button
          className={`icon-btn ${sound ? "" : "muted"}`}
          onClick={() => onSound(!sound)}
          aria-pressed={sound}
          aria-label={sound ? t("Turn alert sounds off") : t("Turn alert sounds on")}
          title={sound ? t("Alert sounds on") : t("Alert sounds off")}
        >
          <Icon name={sound ? "bell" : "bellOff"} />
        </button>
        <select className="units-select" value={units} onChange={(e) => setUnitSystem(e.target.value as UnitSystem)} aria-label={t("Units")} title={t("Units")}>
          {(Object.keys(UNIT_SYSTEMS) as UnitSystem[]).map((u) => (
            <option key={u} value={u}>
              {t(UNIT_SYSTEMS[u].label)}
            </option>
          ))}
        </select>
        <LanguageSelect />
        <div className="theme-switch" role="radiogroup" aria-label={t("Theme")}>
          {THEMES.map((th) => (
            <button key={th.id} role="radio" aria-checked={theme === th.id} aria-label={t(th.label)} title={t(th.label)} className={theme === th.id ? "on" : ""} onClick={() => onTheme(th.id)}>
              <Icon name={th.icon} size={16} />
            </button>
          ))}
        </div>
        <div className="user" title={session.roles.join(", ")}>
          <span className="user-name">{session.display_name}</span>
          <span className="user-station">{session.station}</span>
        </div>
        <button className="icon-btn" onClick={onLogout} aria-label={t("Sign out")} title={t("Sign out")}>
          <Icon name="logout" />
        </button>
      </div>
    </header>
  );
}
