// Live view of the field (MO-03, VI-05; plan section 9): each station's aircraft on a map with
// its telemetry and payload video, relayed by this server so nobody here needs a route to a
// station. Watch only: nothing on this page can command an aircraft or a camera.

import { useEffect, useRef, useState } from "react";
import type { AircraftState } from "@skywin/shared";
import { MapView, modeLabel, num, stationTime } from "@skywin/shared";
import { Icon } from "@skywin/shared/src/components/Icon";
import { DASH } from "@skywin/shared/src/format";
import type { LiveStation, OpsApi } from "./api";
import { go } from "./App";
import { t, tk } from "@skywin/shared/src/i18n";
import { liveState, LIVE_LABEL } from "./model";
import { PageHead } from "./PageHead";
import { useLoad, useNow } from "./useLoad";

type Conn = "connecting" | "live" | "failed";

/** Below this many decoded frames a second the relay is sending key frames only. */
const SLOW_FPS = 4;

/** Peer connection to the operations server for one station's aircraft video. */
function useRelayVideo(api: OpsApi, station: string, aircraft: number, enabled: boolean) {
  const ref = useRef<HTMLVideoElement>(null);
  const [conn, setConn] = useState<Conn>("connecting");
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [fps, setFps] = useState<number | null>(null);

  useEffect(() => {
    if (!enabled) return;
    let closed = false;
    let retry: ReturnType<typeof setTimeout> | null = null;
    let last: { frames: number; at: number } | null = null;
    const pc = new RTCPeerConnection({ iceServers: [] });
    const fail = (msg: string) => {
      if (closed) return;
      setConn("failed");
      setError(msg);
      retry = setTimeout(() => setAttempt((n) => n + 1), 5000);
    };
    pc.addTransceiver("video", { direction: "recvonly" });
    pc.ontrack = (e) => {
      if (ref.current) ref.current.srcObject = e.streams[0] ?? new MediaStream([e.track]);
    };
    pc.onconnectionstatechange = () => {
      if (pc.connectionState === "connected") {
        setConn("live");
        setError(null);
      } else if (pc.connectionState === "failed" || pc.connectionState === "disconnected") fail(t("Video connection lost"));
    };
    setConn("connecting");
    setFps(null);
    const meter = setInterval(async () => {
      if (pc.connectionState !== "connected") return;
      (await pc.getStats()).forEach((s) => {
        if (s.type !== "inbound-rtp" || s.kind !== "video" || typeof s.framesDecoded !== "number") return;
        const now = performance.now();
        if (last && now > last.at) setFps(((s.framesDecoded - last.frames) * 1000) / (now - last.at));
        last = { frames: s.framesDecoded, at: now };
      });
    }, 2000);
    (async () => {
      await pc.setLocalDescription(await pc.createOffer());
      // The server takes one complete offer: wait for local candidates (host only, quick).
      await new Promise<void>((done) => {
        if (pc.iceGatheringState === "complete") return done();
        const t = setTimeout(done, 1500);
        pc.onicegatheringstatechange = () => {
          if (pc.iceGatheringState === "complete") {
            clearTimeout(t);
            done();
          }
        };
      });
      if (closed) return;
      const sdp = await api.liveVideo(station, aircraft, pc.localDescription!.sdp);
      if (closed) return;
      await pc.setRemoteDescription({ type: "answer", sdp });
    })().catch((e) => fail(e instanceof Error ? e.message : String(e)));
    return () => {
      closed = true;
      clearInterval(meter);
      if (retry) clearTimeout(retry);
      pc.close();
    };
  }, [api, station, aircraft, enabled, attempt]);

  return { ref, conn, fps, error, reconnect: () => setAttempt((n) => n + 1) };
}

function RelayVideo({ api, station, a, live }: { api: OpsApi; station: string; a: AircraftState; live: boolean }) {
  const v = a.video;
  const { ref, conn, fps, error, reconnect } = useRelayVideo(api, station, a.system_id, !!v && live);
  if (!v) return null;
  const stale = v.freshness.stale;
  const slow = conn === "live" && fps != null && fps < SLOW_FPS;
  const status = !live
    ? t("Station offline")
    : stale
      ? t("No video from the payload")
      : conn === "live"
        ? slow
          ? t("Live · slow link, about {fps} frame/s", { fps: Math.max(1, Math.round(fps)) })
          : t("Live")
        : conn === "connecting"
          ? t("Connecting…")
          : (error ?? t("Not connected"));
  const tone = !live || stale || conn === "failed" ? "bad" : conn === "live" ? (slow ? "slow" : "ok") : "";
  return (
    <section className="card live-video" aria-label={t("Payload video")}>
      <div className="live-video-head">
        <span className={`live-status ${tone}`} role="status">
          <span className="live-dot" aria-hidden="true" />
          {status}
        </span>
        <span className="dim small num">
          {v.codec?.toUpperCase() ?? DASH} · {Math.round(v.kbps)} kb/s
        </span>
        <span className="spacer" />
        {conn === "failed" && live && (
          <button className="btn small" onClick={reconnect}>
            {t("Retry")}
          </button>
        )}
      </div>
      <div className="live-frame">
        <video ref={ref} autoPlay muted playsInline />
      </div>
    </section>
  );
}

function Readout({ a }: { a: AircraftState }) {
  const cells: [string, string, boolean?][] = [
    [tk("Mode"), modeLabel(a.mode)],
    [tk("Altitude"), num(a.alt_rel_m, 0, " m")],
    [tk("Ground speed"), num(a.groundspeed_ms, 1, " m/s")],
    [tk("Battery"), num(a.battery_pct, 0, "%"), a.battery_pct != null && a.battery_pct < 30],
    [tk("On station"), stationTime(a.time_on_station_s), a.time_on_station_s != null && a.time_on_station_s < 300],
    [tk("From home"), num(a.distance_home_m, 0, " m")],
  ];
  return (
    <dl className="live-readout">
      {cells.map(([k, v, warn]) => (
        <div key={k}>
          <dt>{t(k)}</dt>
          <dd className={`num ${warn ? "t-warn" : ""}`}>{v}</dd>
        </div>
      ))}
    </dl>
  );
}

export function LivePage({ api, theme, station, aircraft }: { api: OpsApi; theme: string; station: string | null; aircraft: string | null }) {
  const now = useNow(1000);
  const load = useLoad(() => api.live(), [api], 2000);
  const stations = load.data;
  const sel: LiveStation | null = stations?.find((s) => s.station === station) ?? stations?.[0] ?? null;
  const fleet = sel?.snapshot?.aircraft ?? [];
  const a = fleet.find((x) => String(x.system_id) === aircraft) ?? fleet[0] ?? null;
  const state = sel ? liveState(sel) : null;

  return (
    <>
      <PageHead
        title={tk("Live")}
        sub={t("Aircraft as their stations see them, relayed through this server. Watch only: control stays with the station.")}
        load={load}
        now={now}
      />
      {stations && stations.length === 0 && (
        <p className="callout ok">
          <Icon name="info" size={16} />
          {t("No station is sending live data. A station sends it while it can reach this server.")}
        </p>
      )}
      {sel && (
        <div className="live">
          <nav className="live-stations card" aria-label={t("Stations")}>
            {stations!.map((s) => {
              const st = liveState(s);
              const n = s.snapshot?.aircraft.length ?? 0;
              return (
                <button key={s.station} className={`live-st ${s === sel ? "on" : ""}`} aria-current={s === sel ? "true" : undefined} onClick={() => go("live", s.station)}>
                  <span className={`live-dot ${st}`} aria-hidden="true" />
                  <span className="live-st-main">
                    <strong>{s.station}</strong>
                    <small>
                      {t(LIVE_LABEL[st])} · {n === 1 ? t("1 aircraft") : t("{n} aircraft", { n })}
                    </small>
                  </span>
                </button>
              );
            })}
          </nav>
          <div className="live-body">
            {fleet.length > 1 && (
              <div className="seg" role="tablist" aria-label={t("Aircraft")}>
                {fleet.map((x) => (
                  <button key={x.system_id} role="tab" aria-selected={x === a} className={x === a ? "on" : ""} onClick={() => go("live", sel.station, { aircraft: String(x.system_id) })}>
                    {x.name}
                  </button>
                ))}
              </div>
            )}
            {state !== "live" && (
              <p className="callout warn">
                <Icon name="alert" size={16} />
                {sel.age_ms != null
                  ? state === "offline"
                    ? t("The station is not connected: this is its last known picture, {n} s old.", { n: Math.round(sel.age_ms / 1000) })
                    : t("No update from the station, {n} s old.", { n: Math.round(sel.age_ms / 1000) })
                  : state === "offline"
                    ? t("The station is not connected: this is its last known picture.")
                    : t("No update from the station.")}
              </p>
            )}
            {a ? (
              <>
                <Readout a={a} />
                <div className={`live-grid ${a.video ? "with-video" : ""}`}>
                  <div className="card live-map">
                    <MapView a={a} theme={theme} route={a.mission?.items ?? null} pois={sel.snapshot?.pois ?? []} />
                  </div>
                  <RelayVideo key={`${sel.station}/${a.system_id}`} api={api} station={sel.station} a={a} live={state !== "offline"} />
                </div>
              </>
            ) : (
              <p className="dim">{t("This station has no aircraft connected.")}</p>
            )}
          </div>
        </div>
      )}
    </>
  );
}
