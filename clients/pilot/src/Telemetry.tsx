import type { AircraftState, LinkStatus } from "@skywin/shared";
import { age, distance, num, heading, staleTitle } from "@skywin/shared";
import type { Freshness } from "@skywin/shared";

function Cell({ label, value, unit, f, what }: { label: string; value: string; unit?: string; f?: Freshness; what?: string }) {
  const stale = f ? f.stale : false;
  return (
    <div className={`cell ${stale ? "stale" : ""}`} title={f && what ? staleTitle(f, what) : undefined}>
      <span className="cell-label">{label}</span>
      <span className="cell-value mono">
        {value}
        {unit && value !== "—" && <span className="cell-unit">{unit}</span>}
      </span>
      {stale && f?.age_ms != null && <span className="cell-age mono">{age(f.age_ms)}</span>}
    </div>
  );
}

export function Telemetry({ a, links }: { a: AircraftState; links: LinkStatus[] }) {
  return (
    <section className="panel">
      <header className="panel-head">Telemetry</header>
      <div className="grid">
        <Cell label="Alt (home)" value={num(a.alt_rel_m, 1)} unit="m" f={a.position} what="Position" />
        <Cell label="Alt AMSL" value={num(a.alt_amsl_m, 0)} unit="m" f={a.position} what="Position" />
        <Cell label="Ground speed" value={num(a.groundspeed_ms, 1)} unit="m/s" f={a.hud} what="Speed" />
        <Cell label="Climb" value={num(a.climb_ms, 1)} unit="m/s" f={a.hud} what="Speed" />
        <Cell label="Heading" value={heading(a.heading_deg)} f={a.position} what="Position" />
        <Cell label="Home" value={distance(a.distance_home_m)} f={a.position} what="Position" />
        <Cell label="Battery" value={num(a.battery_pct, 0)} unit="%" f={a.battery} what="Battery" />
        <Cell label="Voltage" value={num(a.battery_v, 2)} unit="V" f={a.battery} what="Battery" />
        <Cell label="Current" value={num(a.battery_a, 1)} unit="A" f={a.battery} what="Battery" />
        <Cell label="Cell spread" value={num(a.cell_spread_v, 3)} unit="V" f={a.battery} what="Battery" />
        <Cell label="Satellites" value={a.satellites == null ? "—" : String(a.satellites)} f={a.gps} what="GPS" />
        <Cell label="HDOP" value={num(a.hdop, 1)} f={a.gps} what="GPS" />
      </div>
      <div className="sensors" aria-label="Sensor health">
        {a.sensors.map((s) => (
          <span key={s.name} className={`sensor ${a.health.stale ? "stale" : s.healthy ? "ok" : "bad"}`} title={s.healthy ? "healthy" : "unhealthy"}>
            {s.healthy ? "✓" : "✕"} {s.name}
          </span>
        ))}
        {a.sensors.length === 0 && <span className="dim">No health data</span>}
      </div>
      <div className="links">
        {links.map((l) => (
          <div key={l.name} className="link-row">
            <span className={`dot ${l.state}`} aria-hidden="true" />
            <span className="link-name">{l.name}</span>
            <span className="dim">{l.role}</span>
            <span className="link-state">{l.state}</span>
            <span className="mono dim">loss {num(l.loss_pct, 0, "%")}</span>
            <span className="mono dim">RTT {num(l.latency_ms, 0, "ms")}</span>
            {l.error && <span className="t-crit link-err">{l.error}</span>}
          </div>
        ))}
      </div>
    </section>
  );
}
