import { useEffect, useMemo, useState } from "react";
import { CoreClient, defaultCoreUrl, type Alert, type ConnState, type LogEntry, type SessionInfo, type Snapshot, type Text, type MapArea } from "@skywin/shared";

export interface Notice {
  id: number;
  level: number;
  text: string;
  /** The same text, translatable (NF-07). */
  text_tr: Text | null;
}

export interface CoreState {
  client: CoreClient;
  conn: ConnState;
  session: SessionInfo | null;
  snapshot: Snapshot | null;
  /** Local time the last snapshot arrived (robust to clock differences with the core). */
  snapshotAt: number;
  alerts: Alert[];
  log: LogEntry[];
  notices: Notice[];
  dismissNotice: (id: number) => void;
  station: string | null;
  coreVersion: string | null;
  maps: MapArea[];
}

let noticeId = 1;
const NO_MAPS: MapArea[] = [];

export function useCore(): CoreState {
  const client = useMemo(() => new CoreClient(defaultCoreUrl()), []);
  const [conn, setConn] = useState<ConnState>("connecting");
  const [session, setSession] = useState<SessionInfo | null>(null);
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [snapshotAt, setSnapshotAt] = useState(0);
  const [alerts, setAlerts] = useState<Alert[]>([]);
  const [log, setLog] = useState<LogEntry[]>([]);
  const [notices, setNotices] = useState<Notice[]>([]);
  const [hello, setHello] = useState<{ station: string; version: string; maps: MapArea[] } | null>(null);

  useEffect(() => {
    const offs = [
      client.on("state", setConn),
      client.on("session", setSession),
      client.on("snapshot", (s) => {
        setSnapshot(s);
        setSnapshotAt(Date.now());
      }),
      client.on("alerts", (a) => {
        setAlerts(a.alerts);
        setLog(a.log);
      }),
      client.on("notice", (n) => setNotices((v) => [...v, { id: noticeId++, ...n }])),
      client.on("hello", (h) => setHello({ station: h.station_name, version: h.core_version, maps: h.maps ?? [] })),
    ];
    client.connect();
    return () => {
      offs.forEach((o) => o());
      client.close();
    };
  }, [client]);

  return {
    client,
    conn,
    session,
    snapshot,
    snapshotAt,
    alerts,
    log,
    notices,
    dismissNotice: (id) => setNotices((v) => v.filter((n) => n.id !== id)),
    station: hello?.station ?? null,
    coreVersion: hello?.version ?? null,
    /** Offline map areas installed on the core (NF-05). */
    maps: hello?.maps ?? NO_MAPS,
  };
}
