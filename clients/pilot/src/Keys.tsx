// Signing keys (SE-03), for admins: each aircraft's active key, a key waiting to be loaded, and
// the key history. Keys themselves never reach the client, only their ids. Generating or
// rotating changes the station's key file; loading a key onto an aircraft is a tier 3 command
// that needs the aircraft disarmed on the ground.

import { useState } from "react";
import type { AircraftState, SigningKeyInfo, SigningKeyMeta } from "@skywin/shared";
import { t, tk, Icon, utcClock } from "@skywin/shared";
import { signingStatus } from "./signing";

// Why a key left use (from the key file), shown translated.
tk("replaced");
tk("discarded");

function when(ms: number | null | undefined): string {
  if (ms == null) return "—";
  return `${new Date(ms).toISOString().slice(0, 10)} ${utcClock(ms)}`;
}

function Meta({ label, m }: { label: string; m: SigningKeyMeta | null }) {
  return (
    <div>
      <dt>{label}</dt>
      <dd>
        {m ? (
          <>
            <code>{m.id}</code>
            <span className="dim small">
              {" "}
              {t("made {when} by {who}", { when: when(m.created_utc_ms), who: m.created_by })}
              {m.loaded_utc_ms != null && `, ${t("loaded {when}", { when: when(m.loaded_utc_ms) })}`}
              {m.reason && `, ${m.reason}`}
            </span>
          </>
        ) : (
          "—"
        )}
      </dd>
    </div>
  );
}

export function Keys({
  keys,
  signing,
  aircraft,
  busy,
  onRefresh,
  onGenerate,
  onRotate,
  onLoad,
}: {
  keys: SigningKeyInfo[] | null;
  signing: boolean;
  aircraft: AircraftState[];
  busy: boolean;
  onRefresh: () => void;
  onGenerate: (aircraft: number) => void;
  onRotate: (aircraft: number | null, reason: string) => void;
  onLoad: (aircraft: number) => void;
}) {
  const [reason, setReason] = useState("");
  if (keys === null) return <p className="dim">{t("Loading keys…")}</p>;
  if (!signing) return <p>{t("This station does not sign MAVLink traffic: add a signing section to its config.")}</p>;
  // Aircraft heard on a link but without keys yet, then those with keys.
  const known = new Map(keys.map((k) => [k.aircraft, k]));
  const ids = [...new Set([...aircraft.map((a) => a.system_id), ...keys.map((k) => k.aircraft)])].sort((x, y) => x - y);
  const live = new Map(aircraft.map((a) => [a.system_id, a]));
  const reasonOk = reason.trim().length >= 3;
  return (
    <section className="keys" aria-label={t("Signing keys")}>
      <div className="keys-bar">
        <button onClick={onRefresh} disabled={busy}>
          {t("Refresh")}
        </button>
        <label>
          {t("Reason for rotating")}
          <input value={reason} onChange={(e) => setReason(e.target.value)} placeholder={t("for example: laptop SW-L2 lost")} />
        </label>
        <button className="danger" disabled={busy || !reasonOk} onClick={() => onRotate(null, reason.trim())} title={t("Make a new key for every aircraft with one")}>
          {t("Rotate all keys")}
        </button>
      </div>
      {ids.length === 0 && <p className="dim">{t("No aircraft yet. Keys can be made once an aircraft is heard on a link.")}</p>}
      {ids.map((id) => {
        const k = known.get(id);
        const a = live.get(id);
        const st = a ? signingStatus(a.signing) : null;
        const ground = !!a && a.connected && a.armed === false && a.landed === "on_ground";
        return (
          <article key={id} className="fleet-card">
            <header>
              <strong>{k?.name ?? a?.name ?? t("Aircraft {id}", { id })}</strong>
              {st ? (
                <span className={`sign-state sign-${st.tone}`} title={st.detail}>
                  <Icon name={st.icon} size={14} />
                  {st.text}
                </span>
              ) : (
                <span className="dim small">{t("Not connected")}</span>
              )}
            </header>
            <dl className="key-meta">
              <Meta label={t("Active key")} m={k?.active ?? null} />
              <Meta label={t("Waiting to load")} m={k?.pending ?? null} />
            </dl>
            <div className="key-actions">
              {!k?.active && !k?.pending && (
                <button disabled={busy} onClick={() => onGenerate(id)}>
                  {t("Make first key")}
                </button>
              )}
              {k?.active && (
                <button disabled={busy || !reasonOk} onClick={() => onRotate(id, reason.trim())} title={reasonOk ? undefined : t("Give a reason first")}>
                  {t("Rotate this key")}
                </button>
              )}
              {k?.pending && (
                <button className="primary" disabled={busy || !ground} onClick={() => onLoad(id)} title={ground ? undefined : t("Connect the aircraft, disarmed on the ground")}>
                  {t("Load key onto aircraft")}
                </button>
              )}
            </div>
            {k && k.history.length > 0 && (
              <details>
                <summary>{t("Key history ({n})", { n: k.history.length })}</summary>
                <ul className="key-history">
                  {[...k.history].reverse().map((h) => (
                    <li key={h.key.id}>
                      <code>{h.key.id}</code> {t(h.ended)} {when(h.ended_utc_ms)}
                      {h.end_reason && `: ${h.end_reason}`}
                    </li>
                  ))}
                </ul>
              </details>
            )}
          </article>
        );
      })}
    </section>
  );
}
