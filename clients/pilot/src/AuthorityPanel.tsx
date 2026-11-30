// Command authority for one aircraft (MO-02): who flies it, and the ways it changes hands:
// take (nobody holds it), request (ask the holder), hand over (offer to a named station),
// accept or decline a pending transfer, release on the ground, commander take-over.

import { useState } from "react";
import type { AircraftState, AuthorityAction, SessionInfo } from "@skywin/shared";
import { Icon } from "@skywin/shared";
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
  const t = h?.transfer ?? null;
  // Is the pending transfer waiting on this station?
  const forMe = !!t && ((t.kind === "request" && mine) || (t.kind === "offer" && t.to_station === session.station));
  const fromMe = !!t && t.from_station === session.station && t.from_user === session.username;
  const secs = t ? Math.ceil(t.expires_in_ms / 1000) : 0;

  return (
    <section className="rail-section authority-block" aria-label="Command authority">
      <div className="authority">
        <Icon name={mine ? "lock" : "unlock"} size={20} className={mine ? "t-ok" : "dim"} />
        <div className="authority-text">
          {mine ? (
            <>
              <strong>You fly {a.name}</strong>
              <span>Other stations can watch but not command.</span>
            </>
          ) : h ? (
            <>
              <strong>
                {h.username} flies {a.name}
              </strong>
              <span>
                From station {h.station}
                {h.disconnected && ", reconnecting"}
              </span>
            </>
          ) : (
            <>
              <strong>Nobody flies {a.name}</strong>
              <span>{flyer ? "Take command to control it." : "You can watch this flight."}</span>
            </>
          )}
        </div>
        {flyer && !h && (
          <button className="btn primary" disabled={busy} onClick={() => onAuthority({ kind: "claim" })}>
            Take command
          </button>
        )}
        {flyer && h && !mine && !t && (
          <button className="btn" disabled={busy} onClick={() => onAuthority({ kind: "request" })}>
            Request command
          </button>
        )}
      </div>

      {forMe && t && (
        <div className="transfer" role="alert">
          <p>
            {t.kind === "request" ? (
              <>
                <strong>{t.from_user}</strong> at {t.from_station} asks to fly {a.name}.
              </>
            ) : (
              <>
                <strong>{t.from_user}</strong> at {t.from_station} offers you command of {a.name}.
              </>
            )}{" "}
            <span className="dim num">{secs} s</span>
          </p>
          <div className="row-buttons">
            <button className="btn primary small" disabled={busy} onClick={() => onAuthority({ kind: "accept" })}>
              {t.kind === "request" ? `Hand over to ${t.from_station}` : "Take command"}
            </button>
            <button className="btn small" disabled={busy} onClick={() => onAuthority({ kind: "decline" })}>
              Decline
            </button>
          </div>
        </div>
      )}
      {fromMe && t && (
        <div className="transfer waiting" role="status">
          <p>
            {t.kind === "request" ? `Waiting for ${h?.station} to answer your request.` : `Waiting for ${t.to_station} to accept.`}{" "}
            <span className="dim num">{secs} s</span>
          </p>
          <button className="btn small" disabled={busy} onClick={() => onAuthority({ kind: "decline" })}>
            Withdraw
          </button>
        </div>
      )}

      {mine && !t && (
        <div className="row-buttons">
          {handTo === null ? (
            <button className="btn small" disabled={busy} onClick={() => setHandTo("")}>
              Hand over…
            </button>
          ) : (
            <span className="handover">
              <input value={handTo} onChange={(e) => setHandTo(e.target.value)} placeholder="Station name" aria-label="Station to hand command to" autoFocus />
              <button
                className="btn small primary"
                disabled={busy || handTo.trim().length === 0}
                onClick={() => {
                  onAuthority({ kind: "offer", to_station: handTo.trim() });
                  setHandTo(null);
                }}
              >
                Offer
              </button>
              <button className="btn small ghost" onClick={() => setHandTo(null)}>
                Cancel
              </button>
            </span>
          )}
          <button
            className="btn small"
            disabled={busy || inAir}
            title={inAir ? "Release only on the ground, disarmed; in the air, hand over instead" : undefined}
            onClick={() => onAuthority({ kind: "release" })}
          >
            Release
          </button>
        </div>
      )}
      {commander && h && !mine && (
        <div className="row-buttons">
          <button className="btn small danger" disabled={busy} onClick={() => onAuthority({ kind: "take_over" })}>
            Take over now
          </button>
        </div>
      )}
    </section>
  );
}
