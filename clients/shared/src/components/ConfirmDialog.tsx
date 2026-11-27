// Confirmation for tier 2 (dialog stating the effect) and tier 3 (consequence in red, typed
// reason, hold-to-confirm). The core enforces both; this only makes them easy to do right.

import { useEffect, useRef, useState } from "react";
import type { ConfirmRequest } from "../schema/ConfirmRequest";
import { Icon } from "./Icon";

export interface PendingConfirm {
  title: string;
  confirm: ConfirmRequest;
  receivedAt: number;
}

export function ConfirmDialog({
  pending,
  onConfirm,
  onCancel,
  busy,
  error,
}: {
  pending: PendingConfirm;
  onConfirm: (reason: string | null) => void;
  onCancel: () => void;
  busy: boolean;
  error: string | null;
}) {
  const c = pending.confirm;
  const tier3 = c.tier >= 3;
  const [reason, setReason] = useState("");
  const [left, setLeft] = useState(c.expires_in_ms);
  const [hold, setHold] = useState(0);
  const holdStart = useRef<number | null>(null);
  const raf = useRef<number>(0);
  const reasonOk = !c.reason_required || reason.trim().length >= 3;

  useEffect(() => {
    const t = setInterval(() => setLeft(Math.max(0, c.expires_in_ms - (Date.now() - pending.receivedAt))), 250);
    return () => clearInterval(t);
  }, [c.expires_in_ms, pending.receivedAt]);

  useEffect(() => {
    const k = (e: KeyboardEvent) => e.key === "Escape" && onCancel();
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  }, [onCancel]);

  const tickHold = () => {
    if (holdStart.current === null) return;
    const p = Math.min(1, (performance.now() - holdStart.current) / Math.max(c.hold_ms, 1));
    setHold(p);
    if (p >= 1) {
      holdStart.current = null;
      onConfirm(reason.trim());
      return;
    }
    raf.current = requestAnimationFrame(tickHold);
  };
  const startHold = () => {
    if (!reasonOk || busy) return;
    holdStart.current = performance.now();
    raf.current = requestAnimationFrame(tickHold);
  };
  const stopHold = () => {
    holdStart.current = null;
    cancelAnimationFrame(raf.current);
    setHold(0);
  };

  const expired = left <= 0;
  return (
    <div className="modal-backdrop" role="presentation">
      <div className={`modal ${tier3 ? "tier3" : ""}`} role="dialog" aria-modal="true" aria-labelledby="confirm-title">
        <div className="modal-head">
          <h2 id="confirm-title">{pending.title}</h2>
          <span className={`tag ${tier3 ? "tag-crit" : ""}`}>Tier {c.tier}</span>
        </div>
        <p className="modal-effect">{c.effect}</p>
        {c.warning && (
          <p className="modal-warning" role="alert">
            <Icon name="triangle" size={18} />
            <span>{c.warning}</span>
          </p>
        )}
        {c.reason_required && (
          <label className="field">
            <span>Reason</span>
            <small>Saved in the audit log and sent to commanders.</small>
            <textarea value={reason} onChange={(e) => setReason(e.target.value)} rows={2} autoFocus />
          </label>
        )}
        {error && <p className="modal-error">{error}</p>}
        <div className="modal-actions">
          <span className="modal-expiry num">{expired ? "Expired. Send the command again." : `Expires in ${Math.ceil(left / 1000)} s`}</span>
          <button className="btn" onClick={onCancel} disabled={busy}>
            Cancel
          </button>
          {tier3 ? (
            <button
              className="btn danger hold"
              disabled={!reasonOk || busy || expired}
              onPointerDown={startHold}
              onPointerUp={stopHold}
              onPointerLeave={stopHold}
              onKeyDown={(e) => (e.key === " " || e.key === "Enter") && !e.repeat && startHold()}
              onKeyUp={stopHold}
              style={{ ["--hold" as string]: `${hold * 100}%` }}
            >
              <span>{busy ? "Sending…" : !reasonOk ? "Enter a reason first" : `Hold ${(c.hold_ms / 1000).toFixed(0)} s: ${pending.title}`}</span>
            </button>
          ) : (
            <button className="btn primary" onClick={() => onConfirm(null)} disabled={busy || expired} autoFocus>
              {busy ? "Sending…" : pending.title}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
