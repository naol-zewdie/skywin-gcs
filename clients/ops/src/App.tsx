// Operations centre (plan sections 10 and 14): read-only fleet, records, stations and audit
// across every field station, from the operations server. Nothing here commands an aircraft.

import { useEffect, useMemo, useState } from "react";
import type { IconName } from "@skywin/shared";
import { AircraftMark, Icon } from "@skywin/shared/src/components/Icon";
import { t, tk, useLanguage } from "@skywin/shared/src/i18n";
import { LanguageSelect } from "@skywin/shared/src/components/LanguageSelect";
import { OpsApi } from "./api";
import { Login } from "./Login";
import { FleetPage } from "./FleetPage";
import { RecordsPage } from "./RecordsPage";
import { StationsPage } from "./StationsPage";
import { AuditPage } from "./AuditPage";
import { LivePage } from "./LivePage";

type Page = "live" | "fleet" | "records" | "stations" | "audit";
const PAGES: { id: Page; label: string; icon: IconName }[] = [
  { id: "live", label: tk("Live"), icon: "camera" },
  { id: "fleet", label: tk("Fleet"), icon: "layers" },
  { id: "records", label: tk("Records"), icon: "route" },
  { id: "stations", label: tk("Stations"), icon: "signal" },
  { id: "audit", label: tk("Audit log"), icon: "lock" },
];

/** "#/records/R-12?aircraft=SW-01" → { page: "records", arg: "R-12", query: {aircraft: "SW-01"} }. */
export function parseHash(h: string): { page: Page; arg: string | null; query: URLSearchParams } {
  const [path, qs = ""] = h.replace(/^#/, "").split("?");
  const [, page, ...rest] = path.split("/");
  const p = PAGES.find((x) => x.id === page)?.id ?? "fleet";
  const arg = rest.length ? decodeURIComponent(rest.join("/")) : null;
  return { page: p, arg: arg || null, query: new URLSearchParams(qs) };
}

export function go(page: Page, arg?: string | null, query?: Record<string, string | null | undefined>) {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(query ?? {})) if (v) q.set(k, v);
  const qs = q.toString();
  location.hash = `#/${page}${arg ? `/${encodeURIComponent(arg)}` : ""}${qs ? `?${qs}` : ""}`;
}

function useHash() {
  const [h, setH] = useState(location.hash);
  useEffect(() => {
    const on = () => setH(location.hash);
    window.addEventListener("hashchange", on);
    return () => window.removeEventListener("hashchange", on);
  }, []);
  return parseHash(h);
}

const THEME_KEY = "skywin.ops.theme";

function useTheme(): [string, () => void] {
  const [theme, setTheme] = useState(() => {
    try {
      return localStorage.getItem(THEME_KEY) ?? "day";
    } catch {
      return "day";
    }
  });
  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    try {
      localStorage.setItem(THEME_KEY, theme);
    } catch {
      /* not remembered */
    }
  }, [theme]);
  return [theme, () => setTheme((t) => (t === "day" ? "night" : "day"))];
}

export function App() {
  const api = useMemo(() => new OpsApi(), []);
  const [user, setUser] = useState(api.session?.user ?? null);
  const [signedOutReason, setSignedOutReason] = useState<string | null>(null);
  const [theme, toggleTheme] = useTheme();
  const { page, arg, query } = useHash();
  useLanguage();

  useEffect(() => {
    api.onSignedOut = (reason) => {
      setUser(null);
      setSignedOutReason(reason);
    };
  }, [api]);

  if (!user) {
    return (
      <Login
        api={api}
        notice={signedOutReason}
        onSignedIn={() => {
          setSignedOutReason(null);
          setUser(api.session?.user ?? null);
        }}
      />
    );
  }

  return (
    <div className="ops">
      <aside className="side">
        <div className="brand">
          <span className="brand-mark">
            <AircraftMark size={18} />
          </span>
          <span>
            <strong>Skywin</strong>
            <small>{t("Operations")}</small>
          </span>
        </div>
        <nav>
          {PAGES.map((p) => (
            <a key={p.id} href={`#/${p.id}`} className={page === p.id ? "on" : ""} aria-current={page === p.id ? "page" : undefined}>
              <Icon name={p.icon} size={16} />
              {t(p.label)}
            </a>
          ))}
        </nav>
        <div className="side-foot">
          <div className="who">
            <strong>{user.display_name}</strong>
            <small>{user.username}</small>
          </div>
          <div className="side-actions">
            <LanguageSelect className="select small" />
            <button className="icon-btn" onClick={toggleTheme} title={theme === "day" ? t("Night theme") : t("Day theme")} aria-label={t("Switch theme")}>
              <Icon name={theme === "day" ? "moon" : "sun"} size={16} />
            </button>
            <button className="icon-btn" onClick={() => api.signOut()} title={t("Sign out")} aria-label={t("Sign out")}>
              <Icon name="logout" size={16} />
            </button>
          </div>
        </div>
      </aside>
      <main className="main">
        {page === "live" && <LivePage api={api} theme={theme} station={arg} aircraft={query.get("aircraft")} />}
        {page === "fleet" && <FleetPage api={api} />}
        {page === "records" && <RecordsPage api={api} selected={arg} station={query.get("station")} aircraft={query.get("aircraft")} />}
        {page === "stations" && <StationsPage api={api} />}
        {page === "audit" && <AuditPage api={api} station={arg} />}
      </main>
    </div>
  );
}
