import type { AircraftState, Freshness, LinkStatus } from "@skywin/shared";
import { age, distance, heading, Icon, num, staleTitle } from "@skywin/shared";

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
    <section className="rail-section telemetry" aria-label="Telemetry">
      <h3>Flight</h3>
      <dl>
        <Row label="Altitude above home" value={num(a.alt_rel_m, 1)} unit="m" f={a.position} what="Position" />
        <Row label="Altitude above sea level" value={num(a.alt_amsl_m, 0)} unit="m" f={a.position} what="Position" />
        <Row label="Ground speed" value={num(a.groundspeed_ms, 1)} unit="m/s" f={a.hud} what="Speed" />
        <Row label="Climb rate" value={num(a.climb_ms, 1)} unit="m/s" f={a.hud} what="Speed" />
        <Row label="Heading" value={heading(a.heading_deg)} f={a.position} what="Position" />
        <Row label="Distance from home" value={distance(a.distance_home_m)} f={a.position} what="Position" />
      </dl>

      <h3>Power</h3>
      <dl>
        <Row label="Battery" value={num(a.battery_pct, 0)} unit="%" f={a.battery} what="Battery" />
        <Row label="Voltage" value={num(a.battery_v, 2)} unit="V" f={a.battery} what="Battery" />
        <Row label="Current" value={num(a.battery_a, 1)} unit="A" f={a.battery} what="Battery" />
        <Row label="Cell difference" value={num(a.cell_spread_v, 3)} unit="V" f={a.battery} what="Battery" />
      </dl>

      <h3>Navigation</h3>
      <dl>
        <Row label="Satellites" value={a.satellites == null ? "—" : String(a.satellites)} f={a.gps} what="GPS" />
        <Row label="Horizontal precision (HDOP)" value={num(a.hdop, 1)} f={a.gps} what="GPS" />
      </dl>

      <h3>Sensors</h3>
      {a.sensors.length === 0 ? (
        <p className="dim small">No health data received yet.</p>
      ) : unhealthy.length === 0 && !a.health.stale ? (
        <p className="sensors-ok">
          <Icon name="check" size={16} /> All {a.sensors.length} sensors healthy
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

      <h3>Links</h3>
      <ul className="links">
        {links.map((l) => (
          <li key={l.name}>
            <span className={`link-dot ${l.state}`} aria-hidden="true" />
            <span className="link-name">{l.name}</span>
            <span className="link-role">{l.role === "primary" ? "Primary" : l.role === "backup" ? "Backup" : "External tool"}</span>
            <span className="link-state">{l.state === "up" ? "Up" : l.state === "degraded" ? "Degraded" : l.state === "down" ? "Down" : "Waiting"}</span>
            <span className="link-stats num">
              {num(l.loss_pct, 0)}% loss, {num(l.latency_ms, 0)} ms
            </span>
            {l.error && <span className="link-err">{l.error}</span>}
          </li>
        ))}
      </ul>
    </section>
  );
}
