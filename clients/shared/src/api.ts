// Client for the core's WebSocket API. Every request has a req_id and gets exactly one reply.
// Reconnects by itself and resumes the session (authority is kept during the core's grace
// period). It never re-sends a command after a reconnect: a reconnect must not command.

import type { ClientMsg } from "./schema/ClientMsg";
import type { Reply } from "./schema/Reply";
import type { ServerMsg } from "./schema/ServerMsg";
import type { SessionInfo } from "./schema/SessionInfo";
import type { Snapshot } from "./schema/Snapshot";
import type { Alert } from "./schema/Alert";
import type { LogEntry } from "./schema/LogEntry";
import type { Text } from "./schema/Text";
import type { MapArea } from "./schema/MapArea";
import { t } from "./i18n";

export type ConnState = "connecting" | "open" | "closed";

type DistributiveOmit<T, K extends keyof any> = T extends any ? Omit<T, K> : never;
export type Request = DistributiveOmit<ClientMsg, "req_id">;

export interface CoreEvents {
  state: ConnState;
  snapshot: Snapshot;
  alerts: { alerts: Alert[]; log: LogEntry[] };
  notice: { level: number; text: string; text_tr: Text | null };
  hello: { core_version: string; station_name: string; schema_version: number; maps?: MapArea[] };
  session: SessionInfo | null;
}

type Listener<K extends keyof CoreEvents> = (v: CoreEvents[K]) => void;

const TOKEN_KEY = "skywin.session";
export const SCHEMA_VERSION = 1;

function store(): Storage | null {
  try {
    return window.sessionStorage;
  } catch {
    return null;
  }
}

export class CoreClient {
  private ws: WebSocket | null = null;
  private nextId = 1;
  private pending = new Map<number, { resolve: (r: Reply) => void; timer: ReturnType<typeof setTimeout> }>();
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  private listeners: Partial<Record<keyof CoreEvents, Set<(v: any) => void>>> = {};
  private backoff = 500;
  private stopped = false;
  session: SessionInfo | null = null;
  state: ConnState = "connecting";

  constructor(private url: string) {}

  on<K extends keyof CoreEvents>(event: K, fn: Listener<K>): () => void {
    const set = (this.listeners[event] ??= new Set());
    set.add(fn);
    return () => set.delete(fn);
  }

  private emit<K extends keyof CoreEvents>(event: K, v: CoreEvents[K]) {
    this.listeners[event]?.forEach((fn) => fn(v));
  }

  private setState(s: ConnState) {
    this.state = s;
    this.emit("state", s);
  }

  connect() {
    this.stopped = false;
    this.setState("connecting");
    const ws = new WebSocket(this.url);
    this.ws = ws;
    ws.onopen = () => {
      this.backoff = 500;
      this.setState("open");
      const token = this.session?.token ?? store()?.getItem(TOKEN_KEY);
      if (token) {
        this.request({ type: "resume", token }).then((r) => {
          if (r.status === "logged_in") this.setSession(r.session);
          else this.setSession(null);
        });
      }
    };
    ws.onmessage = (ev) => this.handle(JSON.parse(ev.data) as ServerMsg);
    ws.onclose = () => {
      this.ws = null;
      // Outstanding requests fail; the operator sees the failure and decides again.
      for (const [id, p] of this.pending) {
        clearTimeout(p.timer);
        p.resolve({ status: "error", code: "disconnected", message: t("connection to the core was lost"), message_tr: null });
        this.pending.delete(id);
      }
      this.setState("closed");
      if (!this.stopped) {
        setTimeout(() => this.connect(), this.backoff);
        this.backoff = Math.min(this.backoff * 2, 5000);
      }
    };
  }

  close() {
    this.stopped = true;
    this.ws?.close();
  }

  private handle(m: ServerMsg) {
    switch (m.type) {
      case "hello":
        this.emit("hello", m);
        break;
      case "reply": {
        const p = this.pending.get(m.req_id);
        if (p) {
          clearTimeout(p.timer);
          this.pending.delete(m.req_id);
          p.resolve(m.reply);
        }
        break;
      }
      case "snapshot":
        this.emit("snapshot", m.snapshot);
        break;
      case "alerts":
        this.emit("alerts", { alerts: m.alerts, log: m.log });
        break;
      case "notice":
        this.emit("notice", { level: m.level, text: m.text, text_tr: m.text_tr });
        break;
    }
  }

  request(body: Request, timeoutMs = 30_000): Promise<Reply> {
    return new Promise((resolve) => {
      if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
        resolve({ status: "error", code: "disconnected", message: t("not connected to the core"), message_tr: null });
        return;
      }
      const req_id = this.nextId++;
      const timer = setTimeout(() => {
        this.pending.delete(req_id);
        resolve({ status: "error", code: "timeout", message: t("no reply from the core"), message_tr: null });
      }, timeoutMs);
      this.pending.set(req_id, { resolve, timer });
      this.ws.send(JSON.stringify({ ...body, req_id }));
    });
  }

  private setSession(s: SessionInfo | null) {
    this.session = s;
    try {
      if (s) store()?.setItem(TOKEN_KEY, s.token);
      else store()?.removeItem(TOKEN_KEY);
    } catch {
      /* storage unavailable: the session just will not survive a reload */
    }
    this.emit("session", s);
  }

  /** `maxRateHz` caps snapshot updates (remote viewers over slow links). */
  async login(username: string, password: string, station: string, maxRateHz: number | null = null): Promise<Reply> {
    const r = await this.request({ type: "login", username, password, station, max_rate_hz: maxRateHz });
    if (r.status === "logged_in") this.setSession(r.session);
    return r;
  }

  async logout() {
    await this.request({ type: "logout" });
    this.setSession(null);
  }
}

/** Default URL: same origin as the page (the core serves the built station). */
export function defaultCoreUrl(): string {
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  return `${proto}//${location.host}/ws`;
}
