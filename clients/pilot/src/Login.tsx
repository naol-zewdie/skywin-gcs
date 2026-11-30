import { useState } from "react";
import { AircraftMark, unlockAudio, type ConnState, type CoreClient } from "@skywin/shared";
import { PROFILES, type Profile } from "./profile";

const STATION_KEY = "skywin.station";

function savedStation(): string {
  try {
    return localStorage.getItem(STATION_KEY) ?? "pilot-1";
  } catch {
    return "pilot-1";
  }
}

export function Login({
  client,
  conn,
  coreStation,
  coreVersion,
  profile,
  onProfile,
}: {
  client: CoreClient;
  conn: ConnState;
  coreStation: string | null;
  coreVersion: string | null;
  profile: Profile;
  onProfile: (p: Profile) => void;
}) {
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
    const r = await client.login(username.trim(), password, station.trim(), PROFILES[profile].maxRateHz);
    setBusy(false);
    if (r.status === "logged_in") {
      try {
        localStorage.setItem(STATION_KEY, station.trim());
      } catch {
        /* storage unavailable: the station name is just not remembered */
      }
    } else if (r.status === "error") {
      setError(r.code === "bad_credentials" ? "That username and password don't match. Check them and try again." : r.message);
    }
  };

  return (
    <div className="login">
      <form className="login-form" onSubmit={submit}>
        <span className="login-mark">
          <AircraftMark size={28} />
        </span>
        <h1>{PROFILES[profile].title}</h1>
        <p className="login-sub">
          Sign in to {PROFILES[profile].verb} from <strong>{coreStation ?? "this field station"}</strong>.
        </p>

        <div className="field">
          <span id="profile-label">Station type</span>
          <div className="segmented" role="radiogroup" aria-labelledby="profile-label">
            {(Object.keys(PROFILES) as Profile[]).map((p) => (
              <button key={p} type="button" role="radio" aria-checked={profile === p} className={profile === p ? "on" : ""} onClick={() => onProfile(p)}>
                {PROFILES[p].label}
              </button>
            ))}
          </div>
          <small>{PROFILES[profile].hint}</small>
        </div>

        <label className="field">
          <span>Username</span>
          <input value={username} onChange={(e) => setUsername(e.target.value)} autoComplete="username" autoFocus required />
        </label>
        <label className="field">
          <span>Password</span>
          <input type="password" value={password} onChange={(e) => setPassword(e.target.value)} autoComplete="current-password" required />
        </label>
        <label className="field">
          <span>Station name</span>
          <small>Identifies this screen in the audit log and in command handovers.</small>
          <input value={station} onChange={(e) => setStation(e.target.value)} pattern="[A-Za-z0-9_\-]{1,32}" required />
        </label>

        {error && (
          <p className="login-error" role="alert">
            {error}
          </p>
        )}
        <button className="btn primary wide" disabled={busy || conn !== "open"}>
          {busy ? "Signing in…" : "Sign in"}
        </button>

        <p className={`core-status ${conn}`} role="status">
          <span className="link-dot" aria-hidden="true" />
          {conn === "open"
            ? `Connected to the core service, version ${coreVersion}`
            : conn === "connecting"
              ? "Connecting to the core service…"
              : "The core service is not reachable. Retrying every few seconds."}
        </p>
      </form>
    </div>
  );
}
