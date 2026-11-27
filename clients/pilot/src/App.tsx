import { useCallback, useEffect, useRef, useState } from "react";
import {
  AlertBanner,
  AlertDrawer,
  Icon,
  ConfirmDialog,
  Hud,
  MapView,
  playCritical,
  playWarning,
  toneFor,
  type AuthorityAction,
  type FlightCommand,
  type PendingConfirm,
  type Reply,
} from "@skywin/shared";
import { Login } from "./Login";
import { StatusBar, type Theme } from "./StatusBar";
import { Telemetry } from "./Telemetry";
import { Controls, type LastResult } from "./Controls";
import { commandTitle, outcomeOk, outcomeText } from "./commands";
import { useCore } from "./useCore";

const THEME_KEY = "skywin.theme";
const SOUND_KEY = "skywin.sound";

/** Alert tones are off unless this browser turned them on. */
function savedSound(): boolean {
  try {
    return localStorage.getItem(SOUND_KEY) === "on";
  } catch {
    return false;
  }
}
/** Snapshots arrive at 10 Hz; older than this means the core link itself is stale. */
const CORE_STALE_MS = 1500;

function savedTheme(): Theme {
  try {
    const t = localStorage.getItem(THEME_KEY);
    if (t === "day" || t === "night" || t === "sunlight") return t;
  } catch {
    /* ignore */
  }
  return "day";
}

type Pending = PendingConfirm & { onResult: (r: Reply) => void };

export function App() {
  const core = useCore();
  const { client, session, snapshot } = core;
  const [theme, setTheme] = useState<Theme>(savedTheme);
  const [selected, setSelected] = useState<number | null>(null);
  const [pending, setPending] = useState<Pending | null>(null);
  const [busy, setBusy] = useState(false);
  const [confirmError, setConfirmError] = useState<string | null>(null);
  const [last, setLast] = useState<LastResult | null>(null);
  const [now, setNow] = useState(Date.now());
  const heard = useRef(new Set<number>());
  const [sound, setSound] = useState(savedSound);

  useEffect(() => {
    try {
      localStorage.setItem(SOUND_KEY, sound ? "on" : "off");
    } catch {
      /* storage unavailable: the choice lasts until reload */
    }
  }, [sound]);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    try {
      localStorage.setItem(THEME_KEY, theme);
    } catch {
      /* ignore */
    }
  }, [theme]);

  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 250);
    return () => clearInterval(t);
  }, []);

  // Alert tones (when sound is on): critical repeats until acknowledged; a new warning sounds once.
  useEffect(() => {
    if (!session || !sound) return;
    const t = setInterval(() => {
      const tone = toneFor(core.alerts, heard.current);
      if (tone === "critical") playCritical();
      if (tone === "warning") {
        playWarning();
        core.alerts.filter((a) => a.level === 2).forEach((a) => heard.current.add(a.id * 1000 + a.count));
      }
    }, 1500);
    return () => clearInterval(t);
  }, [core.alerts, session, sound]);

  const aircraftList = snapshot?.aircraft ?? [];
  const a = aircraftList.find((x) => x.system_id === selected) ?? aircraftList[0] ?? null;
  useEffect(() => {
    if (selected === null && aircraftList.length > 0) setSelected(aircraftList[0].system_id);
  }, [aircraftList, selected]);

  const finish = useCallback((title: string, r: Reply) => {
    if (r.status === "command_result") setLast({ title, ok: outcomeOk(r.outcome), text: `${outcomeText(r.outcome)}: ${r.detail}`, at: Date.now() });
    else if (r.status === "ok") setLast({ title, ok: true, text: r.detail ?? "done", at: Date.now() });
    else if (r.status === "error") setLast({ title, ok: false, text: r.message, at: Date.now() });
  }, []);

  const handleReply = useCallback(
    (title: string, r: Reply) => {
      if (r.status === "confirm_required") {
        setConfirmError(null);
        setPending({ title, confirm: r.confirm, receivedAt: Date.now(), onResult: (res) => finish(title, res) });
      } else {
        finish(title, r);
      }
    },
    [finish],
  );

  const command = async (c: FlightCommand) => {
    if (!a) return;
    setBusy(true);
    const r = await client.request({ type: "command", aircraft: a.system_id, command: c });
    setBusy(false);
    handleReply(commandTitle(c), r);
  };

  const authority = async (act: AuthorityAction) => {
    if (!a) return;
    const title = act.kind === "claim" ? "Take authority" : act.kind === "release" ? "Release authority" : "Take over authority";
    setBusy(true);
    const r = await client.request({ type: "authority", aircraft: a.system_id, action: act });
    setBusy(false);
    handleReply(title, r);
  };

  const confirm = async (reason: string | null) => {
    if (!pending) return;
    setBusy(true);
    const r = await client.request({ type: "confirm", token: pending.confirm.token, reason });
    setBusy(false);
    if (r.status === "error" && r.code === "reason_required") {
      setConfirmError(r.message);
      return;
    }
    pending.onResult(r);
    setPending(null);
  };

  const cancel = async () => {
    if (!pending) return;
    const p = pending;
    setPending(null);
    await client.request({ type: "cancel", token: p.confirm.token });
    setLast({ title: p.title, ok: false, text: "Cancelled", at: Date.now() });
  };

  const ack = (id: number) => void client.request({ type: "ack_alert", alert_id: id });

  if (!session) {
    return <Login client={client} conn={core.conn} coreStation={core.station} coreVersion={core.coreVersion} />;
  }

  const canAck = session.roles.some((r) => r === "pilot" || r === "payload" || r === "commander");
  const coreStale = core.conn !== "open" || now - core.snapshotAt > CORE_STALE_MS;

  return (
    <div className={`app ${coreStale ? "core-stale" : ""}`}>
      <StatusBar
        aircraft={a}
        all={aircraftList}
        selected={a?.system_id ?? null}
        onSelect={setSelected}
        links={snapshot?.links ?? []}
        session={session}
        now={now}
        theme={theme}
        onTheme={setTheme}
        sound={sound}
        onSound={setSound}
        onLogout={() => void client.logout()}
      />
      {coreStale && (
        <div className="banner banner-1 core-lost" role="alert">
          <Icon name="triangle" size={22} />
          <div className="banner-text">
            <p className="banner-title">{core.conn === "open" ? "No updates from the core service" : "Connection to the core service lost"}</p>
            <p className="banner-action">
              Values on screen are frozen. The aircraft keeps flying under PX4. Reconnecting automatically; use QGroundControl if this lasts.
            </p>
          </div>
        </div>
      )}
      <AlertBanner alerts={core.alerts} onAck={ack} canAck={canAck} />
      {core.notices.map((n) => (
        <div key={n.id} className="notice" role="status">
          <Icon name="bell" size={18} />
          <p>{n.text}</p>
          <button className="btn small" onClick={() => core.dismissNotice(n.id)}>
            Dismiss
          </button>
        </div>
      ))}
      <main className="workspace">
        <div className="stage">
          <div className="stage-map">
            <MapView a={a} theme={theme} />
          </div>
          <AlertDrawer alerts={core.alerts} log={core.log} onAck={ack} canAck={canAck} />
        </div>
        <aside className="rail" aria-label="Aircraft">
          <div className="rail-hud">
            <Hud a={a} />
          </div>
          {a ? (
            <>
              <Controls a={a} session={session} busy={busy} last={last} onCommand={command} onAuthority={authority} />
              <Telemetry a={a} links={snapshot?.links ?? []} />
            </>
          ) : (
            <section className="rail-section rail-empty">
              <h3>No aircraft yet</h3>
              <p>Telemetry appears as soon as an autopilot heartbeat arrives on {(snapshot?.links ?? []).map((l) => l.name).join(" or ") || "a configured link"}.</p>
            </section>
          )}
        </aside>
      </main>
      {pending && <ConfirmDialog pending={pending} onConfirm={confirm} onCancel={cancel} busy={busy} error={confirmError} />}
    </div>
  );
}
