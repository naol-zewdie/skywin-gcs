import { useState } from "react";
import { unlockAudio, type ConnState } from "@skywin/shared";
import type { CoreClient } from "@skywin/shared";

const STATION_KEY = "skywin.station";

function savedStation(): string {
  try {
    return localStorage.getItem(STATION_KEY) ?? "pilot-1";
  } catch {
    return "pilot-1";
  }
}

export function Login({ client, conn, coreStation, coreVersion }: { client: CoreClient; conn: ConnState; coreStation: string | null; coreVersion: string | null }) {
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [station, setStation] = useState(savedStation);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    unlockAudio();
    setBusy(true);
    setError(null);
    const r = await client.login(username.trim(), password, station.trim());
    setBusy(false);
    if (r.status === "logged_in") {
      try {
        localStorage.setItem(STATION_KEY, station.trim());
      } catch {
        /* ignore */
      }
    } else if (r.status === "error") {
      setError(r.message);
    }
  };

  return (
    <div className="login">
      <form className="login-card panel" onSubmit={submit}>
        <div className="brand">
          <svg viewBox="-16 -16 32 32" width="22" height="22" aria-hidden="true">
            <path d="M0,-14 L9,11 L0,6 L-9,11 Z" fill="currentColor" />
          </svg>
          <span>Skywin GCS</span>
        </div>
        <h1>Pilot station</h1>
        <p className="login-sub">
          {conn === "open" ? (
            <>
              Core <span className="mono">{coreStation}</span> · v{coreVersion}
            </>
          ) : (
            <span className="warn-text">{conn === "connecting" ? "Connecting to the core…" : "Core service not reachable — retrying"}</span>
          )}
        </p>
        <label className="field">
          <span>Username</span>
          <input value={username} onChange={(e) => setUsername(e.target.value)} autoComplete="username" autoFocus required />
        </label>
        <label className="field">
          <span>Password</span>
          <input type="password" value={password} onChange={(e) => setPassword(e.target.value)} autoComplete="current-password" required />
        </label>
        <label className="field">
          <span>Station</span>
          <input value={station} onChange={(e) => setStation(e.target.value)} pattern="[A-Za-z0-9_\-]{1,32}" required className="mono" />
        </label>
        {error && <p className="modal-error">{error}</p>}
        <button className="btn primary wide" disabled={busy || conn !== "open"}>
          {busy ? "Signing in…" : "Sign in"}
        </button>
      </form>
    </div>
  );
}
