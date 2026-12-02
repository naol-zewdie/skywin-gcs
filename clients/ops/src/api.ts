// Operations-server API client. The session token lives for the browser tab only
// (sessionStorage), and every 401 signs the user out with the server's reason.

import type { BatteryInfo, FleetAircraft, LogSync, MissionOutcome, RecordSummary, SessionInfo } from "@skywin/shared";

export type FleetEntry = FleetAircraft & { stations: string[] };
export type FleetView = { aircraft: FleetEntry[]; batteries: BatteryInfo[]; server_version: string };

export type StationInfo = {
  name: string;
  created_utc_ms: number;
  last_seen_utc_ms: number | null;
  audit_entries: number;
  records: number;
  version: string | null;
  last_audit_utc_ms: number | null;
};

export type RecordRow = {
  id: string;
  station: string;
  aircraft_name: string;
  started_utc_ms: number;
  takeoff_utc_ms: number | null;
  closed_utc_ms: number;
  flight_s: number | null;
  outcome: MissionOutcome | null;
  verdict: string | null;
  analysis_state: string | null;
  has_log: boolean;
};

export type RecordDetail = {
  record: Omit<RecordSummary, "log"> & { log: LogSync | null };
  received_utc_ms: number;
  log_file: { sha256: string; size_bytes: number | null } | null;
};

export type AuditRow = {
  seq: number;
  t_utc_ms: number;
  core_version: string;
  kind: string;
  actor: { username: string; roles: string; station: string };
  aircraft: number | null;
  detail: Record<string, unknown> | null;
  prev_hash: string;
  hash: string;
};

export type FlightLensStatus = { configured: boolean; waiting: number; last_error: string | null };

export class ApiError extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message);
  }
}

const TOKEN_KEY = "skywin.ops.session";

function load(): { token: string; user: SessionInfo } | null {
  try {
    const s = sessionStorage.getItem(TOKEN_KEY);
    return s ? JSON.parse(s) : null;
  } catch {
    return null;
  }
}

export class OpsApi {
  session = load();
  onSignedOut: (reason: string | null) => void = () => {};

  async login(username: string, password: string): Promise<void> {
    const r = await fetch("/api/login", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ username, password }),
    });
    const body = await r.json().catch(() => ({}));
    if (!r.ok) throw new ApiError(r.status, body.error ?? `sign-in failed (${r.status})`);
    this.session = { token: body.token, user: body.user };
    try {
      sessionStorage.setItem(TOKEN_KEY, JSON.stringify(this.session));
    } catch {
      /* storage unavailable: signed in for this page load only */
    }
  }

  signOut(reason: string | null = null) {
    this.session = null;
    try {
      sessionStorage.removeItem(TOKEN_KEY);
    } catch {
      /* nothing stored */
    }
    this.onSignedOut(reason);
  }

  private async request(path: string): Promise<Response> {
    let r: Response;
    try {
      r = await fetch(path, { headers: { authorization: `Bearer ${this.session?.token ?? ""}` } });
    } catch {
      throw new ApiError(0, "The operations server is not reachable.");
    }
    if (r.status === 401) {
      const body = await r.json().catch(() => ({}));
      this.signOut(body.error ?? "Sign in again.");
      throw new ApiError(401, body.error ?? "Sign in again.");
    }
    if (!r.ok) {
      const body = await r.json().catch(() => ({}));
      throw new ApiError(r.status, body.error ?? `The server answered ${r.status}.`);
    }
    return r;
  }

  async get<T>(path: string): Promise<T> {
    return (await this.request(path)).json();
  }

  fleet = () => this.get<FleetView>("/api/fleet");
  stations = () => this.get<StationInfo[]>("/api/stations");
  record = (id: string) => this.get<RecordDetail>(`/api/records/${encodeURIComponent(id)}`);
  records(f: { station?: string; aircraft?: string }) {
    const q = new URLSearchParams();
    if (f.station) q.set("station", f.station);
    if (f.aircraft) q.set("aircraft", f.aircraft);
    q.set("limit", "500");
    return this.get<RecordRow[]>(`/api/records?${q}`);
  }
  flightlens = () => this.get<FlightLensStatus>("/api/flightlens");
  audit = (station: string, from: number, limit: number) =>
    this.get<AuditRow[]>(`/api/audit/${encodeURIComponent(station)}?from=${from}&limit=${limit}`);

  /** Fetch a flight log with the session and hand it to the browser as a download. */
  async downloadLog(id: string) {
    const blob = await (await this.request(`/api/records/${encodeURIComponent(id)}/log`)).blob();
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `${id}.tlog`;
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 10_000);
  }
}
