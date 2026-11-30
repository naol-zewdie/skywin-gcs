// Payload station: camera and gimbal control under its own authority (separate from flight),
// plus points of interest shared with every station.

import { useState } from "react";
import type { AircraftState, AuthorityAction, PayloadCommand, Poi, SessionInfo } from "@skywin/shared";
import { Icon, age, num, utcClock } from "@skywin/shared";

export function Payload({
  a,
  session,
  pois,
  busy,
  marking,
  onMark,
  onAuthority,
  onCommand,
  onRemovePoi,
}: {
  a: AircraftState;
  session: SessionInfo;
  pois: Poi[];
  busy: boolean;
  marking: boolean;
  onMark: (on: boolean) => void;
  onAuthority: (a: AuthorityAction) => void;
  onCommand: (c: PayloadCommand) => void;
  onRemovePoi: (id: number) => void;
}) {
  const h = a.payload_authority;
  const mine = !!h && h.station === session.station && h.username === session.username;
  const g = a.gimbal;
  const stale = !g || g.freshness.stale;
  const [pitch, setPitch] = useState(-30);
  const [yaw, setYaw] = useState(0);
  const off = !mine || busy || !a.connected;
  const canPayload = session.roles.includes("payload") || session.roles.includes("commander");
  const mark = session.roles.some((r) => r === "pilot" || r === "payload" || r === "commander");
  const mine_pois = pois.filter((p) => p.aircraft === a.system_id);

  return (
    <>
      <section className="rail-section authority-block" aria-label="Camera authority">
        <div className="authority">
          <Icon name="camera" size={20} className={mine ? "t-ok" : "dim"} />
          <div className="authority-text">
            {mine ? (
              <>
                <strong>You control the camera</strong>
                <span>Flight stays with {a.authority ? a.authority.station : "nobody"}.</span>
              </>
            ) : h ? (
              <>
                <strong>{h.username} controls the camera</strong>
                <span>From station {h.station}</span>
              </>
            ) : (
              <>
                <strong>Nobody controls the camera</strong>
                <span>{canPayload ? "Take camera control to point and capture." : "You can watch the camera state."}</span>
              </>
            )}
          </div>
          {canPayload && !mine && (
            <button className={`btn ${h ? "" : "primary"}`} disabled={busy} onClick={() => onAuthority({ kind: "claim_payload" })}>
              {h ? "Take camera" : "Take control"}
            </button>
          )}
          {mine && (
            <button className="btn small" disabled={busy} onClick={() => onAuthority({ kind: "release_payload" })}>
              Release
            </button>
          )}
        </div>
      </section>

      <section className="rail-section gimbal" aria-label="Gimbal">
        <div className="section-head">
          <h3>Gimbal</h3>
          {g?.recording && (
            <span className="rec" role="status">
              <span className="rec-dot" aria-hidden="true" /> Recording
            </span>
          )}
        </div>
        <div className={`gimbal-read ${stale ? "stale" : ""}`} title={stale ? `Gimbal: ${g?.freshness.age_ms == null ? "never received" : `last update ${age(g.freshness.age_ms)} ago`}` : undefined}>
          <div>
            <span className="label">Pitch</span>
            <span className="num big">{num(g?.pitch_deg, 0, "°")}</span>
          </div>
          <div>
            <span className="label">Yaw</span>
            <span className="num big">{num(g?.yaw_deg, 0, "°")}</span>
          </div>
          <div>
            <span className="label">Photos</span>
            <span className="num big">{g ? g.photos : "—"}</span>
          </div>
        </div>

        <div className="gimbal-set">
          <label>
            <span>Pitch {pitch}°</span>
            <input type="range" min={-90} max={30} value={pitch} onChange={(e) => setPitch(Number(e.target.value))} disabled={off} />
          </label>
          <label>
            <span>Yaw {yaw}°</span>
            <input type="range" min={-180} max={180} value={yaw} onChange={(e) => setYaw(Number(e.target.value))} disabled={off} />
          </label>
        </div>
        <div className="row-buttons">
          <button className="btn small primary" disabled={off} onClick={() => onCommand({ kind: "point", pitch_deg: pitch, yaw_deg: yaw })}>
            Point
          </button>
          <button
            className="btn small"
            disabled={off}
            onClick={() => {
              setPitch(0);
              setYaw(0);
              onCommand({ kind: "center" });
            }}
          >
            Center
          </button>
          <button
            className="btn small"
            disabled={off}
            onClick={() => {
              setPitch(-90);
              setYaw(0);
              onCommand({ kind: "look_down" });
            }}
          >
            Look down
          </button>
        </div>

        <h3>Capture</h3>
        <div className="row-buttons">
          <button className="btn" disabled={off} onClick={() => onCommand({ kind: "take_photo" })}>
            <Icon name="camera" size={18} /> Take photo
          </button>
          {g?.recording ? (
            <button className="btn danger" disabled={off} onClick={() => onCommand({ kind: "stop_recording" })}>
              Stop recording
            </button>
          ) : (
            <button className="btn" disabled={off} onClick={() => onCommand({ kind: "start_recording" })}>
              <span className="rec-dot" aria-hidden="true" /> Record
            </button>
          )}
        </div>
        {!mine && canPayload && <p className="ctl-reason">Take camera control to use these.</p>}
      </section>

      <PoiList pois={mine_pois} canMark={mark} marking={marking} onMark={onMark} onRemove={onRemovePoi} />
    </>
  );
}

export function PoiList({
  pois,
  canMark,
  marking,
  onMark,
  onRemove,
}: {
  pois: Poi[];
  canMark: boolean;
  marking: boolean;
  onMark: (on: boolean) => void;
  onRemove: (id: number) => void;
}) {
  return (
    <section className="rail-section" aria-label="Points of interest">
      <div className="section-head">
        <h3>Points of interest</h3>
        {canMark && (
          <button className={`btn small ${marking ? "primary" : ""}`} onClick={() => onMark(!marking)}>
            <Icon name="pin" size={16} /> {marking ? "Click the map…" : "Mark point"}
          </button>
        )}
      </div>
      {pois.length === 0 ? (
        <p className="dim small-text">No points yet. Every station sees the points you mark.</p>
      ) : (
        <ul className="rows poi-rows">
          {pois.map((p) => (
            <li key={p.id} className="row">
              <span className="map-poi-dot" aria-hidden="true" />
              <div className="row-main">
                <span className="row-title">{p.name}</span>
                <span className="row-sub num">
                  {p.lat.toFixed(5)}, {p.lon.toFixed(5)} · {p.by} · {utcClock(p.t_utc_ms)}
                </span>
              </div>
              {canMark && (
                <button className="icon-btn" aria-label={`Remove ${p.name}`} onClick={() => onRemove(p.id)}>
                  <Icon name="x" size={16} />
                </button>
              )}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
