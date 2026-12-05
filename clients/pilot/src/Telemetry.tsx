import type { AircraftState, Freshness, LinkStatus } from "@skywin/shared";
import { t, age, altNum, altUnit, distance, heading, Icon, num, speedNum, speedUnit, staleTitle, vspeedNum, vspeedUnit } from "@skywin/shared";
import { signingStatus } from "./signing";

function Row({ label, value, unit, f, what }: { label: string; value: string; unit?: string; f?: Freshness; what?: string }) {
  const stale = f ? f.stale : false;
  return (
    <div className={`trow ${stale ? "is-stale" : ""}`} title={f && what ? staleTitle(f, what) : undefined}>
      <dt>{label}</dt>
      <dd className="num">
        {stale && f?.age_ms != null && <span className="age">{age(f.age_ms)} old</span>}
        {value}
        {unit && value !== "—" && <span className="unit">{unit}</span>}
      </dd>
    </div>
  );
}

export function Telemetry({ a, links }: { a: AircraftState; links: LinkStatus[] }) {
  const unhealthy = a.sensors.filter((s) => !s.healthy);
  return (
    <section className="rail-section telemetry" aria-label={t("Telemetry")}>
      <h3>{t("Flight")}</h3>
      <dl>
        <Row label={t("Altitude above home")} value={altNum(a.alt_rel_m, 1)} unit={altUnit()} f={a.position} what="Position" />
        <Row label={t("Altitude above sea level")} value={altNum(a.alt_amsl_m, 0)} unit={altUnit()} f={a.position} what="Position" />
        <Row label={t("Ground speed")} value={speedNum(a.groundspeed_ms, 1)} unit={speedUnit()} f={a.hud} what="Speed" />
        <Row label={t("Climb rate")} value={vspeedNum(a.climb_ms, 1)} unit={vspeedUnit()} f={a.hud} what="Speed" />
        <Row label={t("Heading")} value={heading(a.heading_deg)} f={a.position} what="Position" />
        <Row label={t("Distance from home")} value={distance(a.distance_home_m)} f={a.position} what="Position" />
      </dl>

      <h3>{t("Power")}</h3>
      <dl>
        <Row label={t("Battery")} value={num(a.battery_pct, 0)} unit="%" f={a.battery} what="Battery" />
        <Row label={t("Voltage")} value={num(a.battery_v, 2)} unit="V" f={a.battery} what="Battery" />
        <Row label={t("Current")} value={num(a.battery_a, 1)} unit="A" f={a.battery} what="Battery" />
        <Row label={t("Cell difference")} value={num(a.cell_spread_v, 3)} unit="V" f={a.battery} what="Battery" />
      </dl>

      <h3>{t("Navigation")}</h3>
      <dl>
        <Row label={t("Satellites")} value={a.satellites == null ? "—" : String(a.satellites)} f={a.gps} what="GPS" />
        <Row label={t("Horizontal precision (HDOP)")} value={num(a.hdop, 1)} f={a.gps} what="GPS" />
      </dl>

      <h3>{t("Sensors")}</h3>
      {a.sensors.length === 0 ? (
        <p className="dim small">{t("No health data received yet.")}</p>
      ) : unhealthy.length === 0 && !a.health.stale ? (
        <p className="sensors-ok">
          <Icon name="check" size={16} /> {t("All {n} sensors healthy", { n: a.sensors.length })}
        </p>
      ) : (
        <ul className="sensors">
          {a.sensors.map((s) => (
            <li key={s.name} className={a.health.stale ? "is-stale" : s.healthy ? "ok" : "bad"}>
              <Icon name={s.healthy ? "check" : "x"} size={14} />
              {s.name}
            </li>
          ))}
        </ul>
      )}

      <h3>{t("Signing")}</h3>
      {(() => {
        const st = signingStatus(a.signing);
        return (
          <div className="signing-row">
            <span className={`sign-state sign-${st.tone}`}>
              <Icon name={st.icon} size={14} />
              {st.text}
            </span>
            <span className="dim small">{st.detail}</span>
          </div>
        );
      })()}

      <h3>{t("Links")}</h3>
      <ul className="links">
        {links.map((l) => (
          <li key={l.name}>
            <span className={`link-dot ${l.state}`} aria-hidden="true" />
            <span className="link-name">{l.name}</span>
            <span className="link-role">{l.role === "primary" ? t("Primary") : l.role === "backup" ? t("Backup") : t("External tool")}</span>
            <span className="link-state">{l.state === "up" ? t("Up") : l.state === "degraded" ? t("Degraded") : l.state === "down" ? t("Down") : t("Waiting")}</span>
            <span className="link-stats num">
              {t("{pct}% loss", { pct: num(l.loss_pct, 0) })}, {num(l.latency_ms, 0)} ms
            </span>
            {l.error && <span className="link-err">{l.error}</span>}
          </li>
        ))}
      </ul>
    </section>
  );
}
