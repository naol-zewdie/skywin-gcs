// Payload station: camera and gimbal control under its own authority (separate from flight),
// plus points of interest shared with every station.

import { useState } from "react";
import type { AircraftState, AuthorityAction, PayloadCommand, Poi, SessionInfo } from "@skywin/shared";
import { t, Icon, age, num, utcClock } from "@skywin/shared";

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
      <section className="rail-section authority-block" aria-label={t("Camera authority")}>
        <div className="authority">
          <Icon name="camera" size={20} className={mine ? "t-ok" : "dim"} />
          <div className="authority-text">
            {mine ? (
              <>
                <strong>{t("You control the camera")}</strong>
                <span>{t("Flight stays with {station}.", { station: a.authority ? a.authority.station : t("nobody") })}</span>
              </>
            ) : h ? (
              <>
                <strong>{t("{user} controls the camera", { user: h.username })}</strong>
                <span>{t("From station {station}", { station: h.station })}</span>
              </>
            ) : (
              <>
                <strong>{t("Nobody controls the camera")}</strong>
                <span>{canPayload ? t("Take camera control to point and capture.") : t("You can watch the camera state.")}</span>
              </>
            )}
          </div>
          {canPayload && !mine && (
            <button className={`btn ${h ? "" : "primary"}`} disabled={busy} onClick={() => onAuthority({ kind: "claim_payload" })}>
              {h ? t("Take camera") : t("Take control")}
            </button>
          )}
          {mine && (
            <button className="btn small" disabled={busy} onClick={() => onAuthority({ kind: "release_payload" })}>
              {t("Release")}
            </button>
          )}
        </div>
      </section>

      <section className="rail-section gimbal" aria-label={t("Gimbal")}>
        <div className="section-head">
          <h3>{t("Gimbal")}</h3>
          {g?.recording && (
            <span className="rec" role="status">
              <span className="rec-dot" aria-hidden="true" /> {t("Recording")}
            </span>
          )}
        </div>
        <div className={`gimbal-read ${stale ? "stale" : ""}`} title={stale ? (g?.freshness.age_ms == null ? t("{what}: never received", { what: t("Gimbal") }) : t("{what}: last update {age} ago", { what: t("Gimbal"), age: age(g.freshness.age_ms) })) : undefined}>
          <div>
            <span className="label">{t("Pitch")}</span>
            <span className="num big">{num(g?.pitch_deg, 0, "°")}</span>
          </div>
          <div>
            <span className="label" title={g?.yaw_frame === "earth" ? t("Measured from north") : g?.yaw_frame === "vehicle" ? t("Measured from the aircraft nose") : t("The gimbal's flags do not say what its yaw is measured from")}>
              Yaw {g?.yaw_frame === "earth" ? "from north" : g?.yaw_frame === "vehicle" ? "from nose" : "(frame unknown)"}
            </span>
            <span className="num big">{num(g?.yaw_deg, 0, "°")}</span>
          </div>
          <div>
            <span className="label">{t("Photos")}</span>
            <span className="num big">{g ? g.photos : "—"}</span>
          </div>
        </div>

        <div className="gimbal-set">
          <label>
            <span>{t("Pitch {deg}°", { deg: pitch })}</span>
            <input type="range" min={-90} max={30} value={pitch} onChange={(e) => setPitch(Number(e.target.value))} disabled={off} />
          </label>
          <label>
            <span>{t("Yaw {deg}°", { deg: yaw })}</span>
            <input type="range" min={-180} max={180} value={yaw} onChange={(e) => setYaw(Number(e.target.value))} disabled={off} />
          </label>
        </div>
        <div className="row-buttons">
          <button className="btn small primary" disabled={off} onClick={() => onCommand({ kind: "point", pitch_deg: pitch, yaw_deg: yaw })}>
            {t("Point")}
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
            {t("Center")}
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
            {t("Look down")}
          </button>
        </div>

        <h3>{t("Capture")}</h3>
        <div className="row-buttons">
          <button className="btn" disabled={off} onClick={() => onCommand({ kind: "take_photo" })}>
            <Icon name="camera" size={18} /> {t("Take photo")}
          </button>
          {g?.recording ? (
            <button className="btn danger" disabled={off} onClick={() => onCommand({ kind: "stop_recording" })}>
              {t("Stop recording")}
            </button>
          ) : (
            <button className="btn" disabled={off} onClick={() => onCommand({ kind: "start_recording" })}>
              <span className="rec-dot" aria-hidden="true" /> {t("Record")}
            </button>
          )}
        </div>
        {!mine && canPayload && <p className="ctl-reason">{t("Take camera control to use these.")}</p>}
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
    <section className="rail-section" aria-label={t("Points of interest")}>
      <div className="section-head">
        <h3>{t("Points of interest")}</h3>
        {canMark && (
          <button className={`btn small ${marking ? "primary" : ""}`} onClick={() => onMark(!marking)}>
            <Icon name="pin" size={16} /> {marking ? t("Click the map…") : t("Mark point")}
          </button>
        )}
      </div>
      {pois.length === 0 ? (
        <p className="dim small-text">{t("No points yet. Every station sees the points you mark.")}</p>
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
                <button className="icon-btn" aria-label={t("Remove {name}", { name: p.name })} onClick={() => onRemove(p.id)}>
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
