import { useState } from "react";
import { t, tr, AircraftMark, unlockAudio, type ConnState, type CoreClient } from "@skywin/shared";
import { PROFILES, type Profile } from "./profile";
import { LanguageSelect } from "@skywin/shared/src/components/LanguageSelect";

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
      setError(r.code === "bad_credentials" ? t("That username and password don't match. Check them and try again.") : tr(r.message_tr, r.message));
    }
  };

  return (
    <div className="login">
      <form className="login-form" onSubmit={submit}>
        <div className="login-top">
          <span className="login-mark">
            <AircraftMark size={28} />
          </span>
          <LanguageSelect />
        </div>
        <h1>{t(PROFILES[profile].title)}</h1>
        <p className="login-sub">
          {t("Sign in to {verb} from {station}.", { verb: t(PROFILES[profile].verb), station: coreStation ?? t("this field station") })}
        </p>

        <div className="field">
          <span id="profile-label">{t("Station type")}</span>
          <div className="segmented" role="radiogroup" aria-labelledby="profile-label">
            {(Object.keys(PROFILES) as Profile[]).map((p) => (
              <button key={p} type="button" role="radio" aria-checked={profile === p} className={profile === p ? "on" : ""} onClick={() => onProfile(p)}>
                {t(PROFILES[p].label)}
              </button>
            ))}
          </div>
          <small>{t(PROFILES[profile].hint)}</small>
        </div>

        <label className="field">
          <span>{t("Username")}</span>
          <input value={username} onChange={(e) => setUsername(e.target.value)} autoComplete="username" autoFocus required />
        </label>
        <label className="field">
          <span>{t("Password")}</span>
          <input type="password" value={password} onChange={(e) => setPassword(e.target.value)} autoComplete="current-password" required />
        </label>
        <label className="field">
          <span>{t("Station name")}</span>
          <small>{t("Identifies this screen in the audit log and in command handovers.")}</small>
          <input value={station} onChange={(e) => setStation(e.target.value)} pattern="[A-Za-z0-9_\-]{1,32}" required />
        </label>

        {error && (
          <p className="login-error" role="alert">
            {error}
          </p>
        )}
        <button className="btn primary wide" disabled={busy || conn !== "open"}>
          {busy ? t("Signing in…") : t("Sign in")}
        </button>

        <p className={`core-status ${conn}`} role="status">
          <span className="link-dot" aria-hidden="true" />
          {conn === "open"
            ? t("Connected to the core service, version {v}", { v: coreVersion ?? "?" })
            : conn === "connecting"
              ? t("Connecting to the core service…")
              : t("The core service is not reachable. Retrying every few seconds.")}
        </p>
      </form>
    </div>
  );
}
