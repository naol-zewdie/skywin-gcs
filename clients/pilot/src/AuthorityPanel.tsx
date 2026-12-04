// Command authority for one aircraft (MO-02): who flies it, and the ways it changes hands:
// take (nobody holds it), request (ask the holder), hand over (offer to a named station),
// accept or decline a pending transfer, release on the ground, commander take-over.

import { useState } from "react";
import type { AircraftState, AuthorityAction, SessionInfo } from "@skywin/shared";
import { t, Icon } from "@skywin/shared";
import { airborne } from "./commands";

export function AuthorityPanel({
  a,
  session,
  busy,
  onAuthority,
}: {
  a: AircraftState;
  session: SessionInfo;
  busy: boolean;
  onAuthority: (a: AuthorityAction) => void;
}) {
  const [handTo, setHandTo] = useState<string | null>(null);
  const h = a.authority;
  const mine = !!h && h.station === session.station && h.username === session.username;
  const flyer = session.roles.includes("pilot") || session.roles.includes("commander");
  const commander = session.roles.includes("commander");
  const inAir = airborne(a);
  const tr = h?.transfer ?? null;
  // Is the pending transfer waiting on this station?
  const forMe = !!tr && ((tr.kind === "request" && mine) || (tr.kind === "offer" && tr.to_station === session.station));
  const fromMe = !!tr && tr.from_station === session.station && tr.from_user === session.username;
  const secs = tr ? Math.ceil(tr.expires_in_ms / 1000) : 0;

  return (
    <section className="rail-section authority-block" aria-label={t("Command authority")}>
      <div className="authority">
        <Icon name={mine ? "lock" : "unlock"} size={20} className={mine ? "t-ok" : "dim"} />
        <div className="authority-text">
          {mine ? (
            <>
              <strong>{t("You fly {aircraft}", { aircraft: a.name })}</strong>
              <span>{t("Other stations can watch but not command.")}</span>
            </>
          ) : h ? (
            <>
              <strong>{t("{user} flies {aircraft}", { user: h.username, aircraft: a.name })}</strong>
              <span>
                {t("From station {station}", { station: h.station })}
                {h.disconnected && `, ${t("reconnecting")}`}
              </span>
            </>
          ) : (
            <>
              <strong>{t("Nobody flies {aircraft}", { aircraft: a.name })}</strong>
              <span>{flyer ? t("Take command to control it.") : t("You can watch this flight.")}</span>
            </>
          )}
        </div>
        {flyer && !h && (
          <button className="btn primary" disabled={busy} onClick={() => onAuthority({ kind: "claim" })}>
            {t("Take command")}
          </button>
        )}
        {flyer && h && !mine && !tr && (
          <button className="btn" disabled={busy} onClick={() => onAuthority({ kind: "request" })}>
            {t("Request command")}
          </button>
        )}
      </div>

      {forMe && tr && (
        <div className="transfer" role="alert">
          <p>
            {tr.kind === "request" ? (
              <>
                {t("{user} at {station} asks to fly {aircraft}.", { user: tr.from_user, station: tr.from_station, aircraft: a.name })}
              </>
            ) : (
              <>
                {t("{user} at {station} offers you command of {aircraft}.", { user: tr.from_user, station: tr.from_station, aircraft: a.name })}
              </>
            )}{" "}
            <span className="dim num">{secs} s</span>
          </p>
          <div className="row-buttons">
            <button className="btn primary small" disabled={busy} onClick={() => onAuthority({ kind: "accept" })}>
              {tr.kind === "request" ? t("Hand over to {station}", { station: tr.from_station }) : t("Take command")}
            </button>
            <button className="btn small" disabled={busy} onClick={() => onAuthority({ kind: "decline" })}>
              {t("Decline")}
            </button>
          </div>
        </div>
      )}
      {fromMe && tr && (
        <div className="transfer waiting" role="status">
          <p>
            {tr.kind === "request" ? t("Waiting for {station} to answer your request.", { station: h?.station ?? "?" }) : t("Waiting for {station} to accept.", { station: tr.to_station ?? "?" })}{" "}
            <span className="dim num">{secs} s</span>
          </p>
          <button className="btn small" disabled={busy} onClick={() => onAuthority({ kind: "decline" })}>
            {t("Withdraw")}
          </button>
        </div>
      )}

      {mine && !tr && (
        <div className="row-buttons">
          {handTo === null ? (
            <button className="btn small" disabled={busy} onClick={() => setHandTo("")}>
              {t("Hand over…")}
            </button>
          ) : (
            <span className="handover">
              <input value={handTo} onChange={(e) => setHandTo(e.target.value)} placeholder={t("Station name")} aria-label={t("Station to hand command to")} autoFocus />
              <button
                className="btn small primary"
                disabled={busy || handTo.trim().length === 0}
                onClick={() => {
                  onAuthority({ kind: "offer", to_station: handTo.trim() });
                  setHandTo(null);
                }}
              >
                {t("Offer")}
              </button>
              <button className="btn small ghost" onClick={() => setHandTo(null)}>
                {t("Cancel")}
              </button>
            </span>
          )}
          <button
            className="btn small"
            disabled={busy || inAir}
            title={inAir ? t("Release only on the ground, disarmed; in the air, hand over instead") : undefined}
            onClick={() => onAuthority({ kind: "release" })}
          >
            {t("Release")}
          </button>
        </div>
      )}
      {commander && h && !mine && (
        <div className="row-buttons">
          <button className="btn small danger" disabled={busy} onClick={() => onAuthority({ kind: "take_over" })}>
            {t("Take over now")}
          </button>
        </div>
      )}
    </section>
  );
}
