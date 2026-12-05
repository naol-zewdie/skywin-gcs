// Live video from the payload (VI-01..03): WebRTC from the core, the link's health, and
// click-to-geolocate. A click asks the core where that point of the frame is on the ground;
// the answer comes with its accuracy and can be kept as a point of interest.

import { useEffect, useRef, useState } from "react";
import type { AircraftState, CoreClient, GeoPoint } from "@skywin/shared";
import { t, tr, Icon, age, stationTime } from "@skywin/shared";

type Conn = "connecting" | "live" | "failed";

/** Below this many decoded frames a second the picture has been cut down for a slow link. */
const SLOW_FPS = 4;

export interface Geolocated {
  point: GeoPoint;
  source: string;
  /** Where in the frame (0..1). */
  u: number;
  v: number;
}

/** Peer connection to the core; reconnects after failures while mounted. */
function useLiveVideo(client: CoreClient, aircraft: number, enabled: boolean) {
  const ref = useRef<HTMLVideoElement>(null);
  const [conn, setConn] = useState<Conn>("connecting");
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  // Frames decoded per second, measured here: the core sends key frames only to a viewer
  // whose link loses packets (VI-05), so a low rate means this link is slow.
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
      retry = setTimeout(() => setAttempt((n) => n + 1), 4000);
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
      const stats = await pc.getStats();
      stats.forEach((s) => {
        if (s.type !== "inbound-rtp" || s.kind !== "video" || typeof s.framesDecoded !== "number") return;
        const now = performance.now();
        if (last && now > last.at) setFps(((s.framesDecoded - last.frames) * 1000) / (now - last.at));
        last = { frames: s.framesDecoded, at: now };
      });
    }, 2000);
    (async () => {
      await pc.setLocalDescription(await pc.createOffer());
      // The core takes one complete offer: wait for local candidates (host only, quick).
      await new Promise<void>((done) => {
        if (pc.iceGatheringState === "complete") return done();
        const timer = setTimeout(done, 1500);
        pc.onicegatheringstatechange = () => {
          if (pc.iceGatheringState === "complete") {
            clearTimeout(timer);
            done();
          }
        };
      });
      if (closed) return;
      const r = await client.request({ type: "video_offer", aircraft, sdp: pc.localDescription!.sdp });
      if (closed) return;
      if (r.status !== "video_answer") return fail(r.status === "error" ? tr(r.message_tr, r.message) : t("Unexpected reply to the video offer"));
      await pc.setRemoteDescription({ type: "answer", sdp: r.sdp });
    })().catch((e) => fail(String(e)));
    return () => {
      closed = true;
      clearInterval(meter);
      if (retry) clearTimeout(retry);
      pc.close();
    };
  }, [client, aircraft, enabled, attempt]);

  return { ref, conn, fps, error, reconnect: () => setAttempt((n) => n + 1) };
}

/** Where a click falls in the picture, allowing for letterboxing (object-fit: contain). */
function frameCoords(e: React.MouseEvent<HTMLVideoElement>): { u: number; v: number } | null {
  const el = e.currentTarget;
  const r = el.getBoundingClientRect();
  const vw = el.videoWidth || 16;
  const vh = el.videoHeight || 9;
  const scale = Math.min(r.width / vw, r.height / vh);
  const w = vw * scale;
  const h = vh * scale;
  const u = (e.clientX - r.left - (r.width - w) / 2) / w;
  const v = (e.clientY - r.top - (r.height - h) / 2) / h;
  return u >= 0 && u <= 1 && v >= 0 && v <= 1 ? { u, v } : null;
}

function distanceM(a: AircraftState, p: GeoPoint): number | null {
  if (a.lat == null || a.lon == null) return null;
  const dn = (p.lat - a.lat) * 111_320;
  const de = (p.lon - a.lon) * 111_320 * Math.cos((a.lat * Math.PI) / 180);
  return Math.hypot(dn, de);
}

export function VideoPanel({
  a,
  client,
  canMark,
  target,
  onTarget,
  onMark,
  onBookmark,
}: {
  a: AircraftState;
  client: CoreClient;
  canMark: boolean;
  target: Geolocated | null;
  onTarget: (t: Geolocated | null) => void;
  onMark: (p: GeoPoint) => void;
  /** Bookmark the video now; null when this user may not. */
  onBookmark: (() => void) | null;
}) {
  const v = a.video;
  const { ref, conn, fps, error, reconnect } = useLiveVideo(client, a.system_id, !!v);
  const [large, setLarge] = useState(false);
  const [open, setOpen] = useState(true);
  // The frame takes the picture's own shape, so clicks and marks map straight to it.
  const [aspect, setAspect] = useState("16 / 9");
  const [problem, setProblem] = useState<string | null>(null);
  const [asking, setAsking] = useState(false);
  if (!v) return null;

  const stale = v.freshness.stale;
  const slow = conn === "live" && fps != null && fps < SLOW_FPS;
  const status = stale
    ? v.freshness.age_ms == null
      ? t("No video from the payload")
      : t("No video for {age}", { age: age(v.freshness.age_ms) })
    : conn === "live"
      ? slow
        ? t("Live · slow link, about {fps} frame/s", { fps: Math.max(1, Math.round(fps)) })
        : t("Live")
      : conn === "connecting"
        ? t("Connecting…")
        : (error ?? t("Not connected"));

  const click = async (e: React.MouseEvent<HTMLVideoElement>) => {
    const at = frameCoords(e);
    if (!at || asking) return;
    setAsking(true);
    const r = await client.request({ type: "geolocate", aircraft: a.system_id, u: at.u, v: at.v });
    setAsking(false);
    if (r.status === "geolocated") {
      setProblem(null);
      onTarget({ point: r.point, source: r.source, ...at });
    } else {
      onTarget(null);
      setProblem(r.status === "error" ? tr(r.message_tr, r.message) : t("No answer"));
    }
  };

  const d = target ? distanceM(a, target.point) : null;

  return (
    <section className={`video-dock ${large ? "large" : ""} ${open ? "" : "closed"}`} aria-label={t("Payload video")}>
      <div className="video-head">
        <span className={`video-status ${stale || conn === "failed" ? "bad" : conn === "live" ? (slow ? "slow" : "ok") : ""}`} role="status">
          <span className="video-dot" aria-hidden="true" />
          {status}
        </span>
        <span className="video-meta num">
          {v.codec?.toUpperCase() ?? "—"} · {Math.round(v.kbps)} kb/s
          {v.recording && <span className="rec"> · <span className="rec-dot" aria-hidden="true" /> {t("REC")}</span>}
        </span>
        {a.time_on_station_s != null && (
          <span className={`video-station num ${a.time_on_station_s < 300 ? "low" : ""}`} title={t("Time before the aircraft must start home to land at PX4's low-battery warning level")}>
            {t("On station {time}", { time: stationTime(a.time_on_station_s) })}
          </span>
        )}
        <span className="spacer" />
        {conn === "failed" && (
          <button className="btn small" onClick={reconnect}>
            {t("Retry")}
          </button>
        )}
        {open && onBookmark && (
          <button className="btn small" onClick={onBookmark} title={t("Bookmark this moment (B)")}>
            <Icon name="pin" size={14} /> {t("Bookmark")}
          </button>
        )}
        {open && (
          <button className="btn small" onClick={() => setLarge((l) => !l)} aria-pressed={large}>
            {large ? t("Smaller") : t("Larger")}
          </button>
        )}
        <button className={`icon-btn video-fold ${open ? "" : "folded"}`} onClick={() => setOpen((o) => !o)} aria-expanded={open} aria-label={open ? t("Hide video") : t("Show video")} title={open ? t("Hide video") : t("Show video")}>
          <Icon name="chevron" size={16} />
        </button>
      </div>
      <div className={`video-frame ${stale ? "stale" : ""}`} style={{ aspectRatio: aspect }}>
        <video
          ref={ref}
          autoPlay
          muted
          playsInline
          onClick={click}
          onResize={(e) => {
            const el = e.currentTarget;
            if (el.videoWidth && el.videoHeight) setAspect(`${el.videoWidth} / ${el.videoHeight}`);
          }}
          title={t("Click to find that point on the ground")}
        />
        <span className="video-reticle" aria-hidden="true" />
        {target && <span className="video-mark" style={{ left: `${target.u * 100}%`, top: `${target.v * 100}%` }} aria-hidden="true" />}
      </div>
      <div className="video-foot">
        <span className={`video-chip ${v.pose_source === "klv" ? "" : "warn"}`} title={v.pose_source === "telemetry" ? t("No fresh KLV: the pose comes from the aircraft and gimbal, so points are less accurate") : undefined}>
          {v.pose_source === "klv" ? t("KLV pose") : v.pose_source === "telemetry" ? t("Telemetry pose") : t("No pose")}
        </span>
        {v.center ? (
          <span className="num">
            Centre ±{Math.round(v.center.accuracy_m)} m · {Math.round(v.center.slant_range_m)} m slant
          </span>
        ) : (
          <span className="dim">{v.center_problem ?? t("No frame centre")}</span>
        )}
        {v.viewers > 1 && <span className="dim num">{v.viewers} watching</span>}
        {v.viewers_slow > 0 && <span className="dim num">{v.viewers_slow} on a slow link</span>}
      </div>
      {(target || problem) && (
        <div className="video-target" role="status">
          {target ? (
            <>
              <Icon name="crosshair" size={16} className="t-camera" />
              <div className="row-main">
                <span className="num">
                  {target.point.lat.toFixed(6)}, {target.point.lon.toFixed(6)}
                </span>
                <span className="row-sub num">
                  ±{Math.round(target.point.accuracy_m)} m (95%){d != null && ` · ${Math.round(d)} m from the aircraft`} · {target.source === "klv" ? "KLV" : "telemetry"}
                </span>
              </div>
              {canMark && (
                <button className="btn small" onClick={() => onMark(target.point)}>
                  <Icon name="pin" size={16} /> {t("Mark")}
                </button>
              )}
              <button className="icon-btn" aria-label={t("Clear point")} onClick={() => onTarget(null)}>
                <Icon name="x" size={16} />
              </button>
            </>
          ) : (
            <>
              <Icon name="alert" size={16} className="t-warn" />
              <span className="row-main">{problem}</span>
              <button className="icon-btn" aria-label={t("Dismiss")} onClick={() => setProblem(null)}>
                <Icon name="x" size={16} />
              </button>
            </>
          )}
        </div>
      )}
    </section>
  );
}
