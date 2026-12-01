import { useState } from "react";
import { AircraftMark } from "@skywin/shared/src/components/Icon";
import { ApiError, type OpsApi } from "./api";

export function Login({ api, notice, onSignedIn }: { api: OpsApi; notice: string | null; onSignedIn: () => void }) {
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await api.login(username.trim(), password);
      onSignedIn();
    } catch (err) {
      if (err instanceof ApiError && err.status === 401) setError("That username and password don't match. Check them and try again.");
      else if (err instanceof TypeError) setError("The operations server is not reachable.");
      else setError(err instanceof Error ? err.message : String(err));
      setBusy(false);
    }
  };

  return (
    <div className="login">
      <form className="login-form" onSubmit={submit}>
        <span className="login-mark">
          <AircraftMark size={28} />
        </span>
        <h1>Operations</h1>
        <p className="login-sub">Fleet, mission records and audit logs from every field station. Read-only: aircraft are flown from the stations.</p>
        {notice && <p className="login-note">{notice}</p>}
        {error && (
          <p className="login-error" role="alert">
            {error}
          </p>
        )}
        <label className="field">
          <span>Username</span>
          <input value={username} onChange={(e) => setUsername(e.target.value)} autoComplete="username" autoFocus required />
        </label>
        <label className="field">
          <span>Password</span>
          <input type="password" value={password} onChange={(e) => setPassword(e.target.value)} autoComplete="current-password" required />
        </label>
        <button className="btn primary wide" disabled={busy || !username.trim() || !password}>
          {busy ? "Signing in…" : "Sign in"}
        </button>
      </form>
    </div>
  );
}
