import { useCallback, useEffect, useRef, useState } from "react";
import { t, tk,
  AlertBanner,
  AlertDrawer,
  Icon,
  ConfirmDialog,
  Hud,
  MapView,
  playCritical,
  playWarning,
  utcClock,
  toneFor,
  useUnitSystem,
  tr,
  annotateSI,
  type AuthorityAction,
  type FlightCommand,
  type PayloadCommand,
  type MissionOutcome,
  type PendingConfirm,
  type ProcedureInfo,
  type RecordListItem,
  type RecordSummary,
  type Reply,
  type TemplateInfo,
} from "@skywin/shared";
import { Plan, type PlanDraft, type PlanResult } from "./Plan";
import { Checklist } from "./Checklist";
import { RecordList, RecordView } from "./Records";
import { Fleet } from "./Fleet";
import { SurveyProgress, WhatNextPanel } from "./WhatNext";
import type { BatteryInfo, FleetAircraft, SigningKeyInfo } from "@skywin/shared";
import { Login } from "./Login";
import { StatusBar, type Theme } from "./StatusBar";
import { Telemetry } from "./Telemetry";
import { Controls, type LastResult } from "./Controls";
import { commandTitle, outcomeOk, outcomeText } from "./commands";
import { useCore } from "./useCore";
import { AuthorityPanel } from "./AuthorityPanel";
import { Payload, PoiList } from "./Payload";
import { VideoPanel, type Geolocated } from "./Video";
import { Bookmarks } from "./Bookmarks";
import { Overview } from "./Commander";
import { Keys } from "./Keys";
import { effectiveProfile, PROFILES, savedProfile, saveProfile, type Profile } from "./profile";

const THEME_KEY = "skywin.theme";
const SOUND_KEY = "skywin.sound";

/** Alert tones are off unless this browser turned them on. */
function savedSound(): boolean {
  try {
    return localStorage.getItem(SOUND_KEY) === "on";
  } catch {
    return false;
  }
}
/** Snapshots arrive at 10 Hz; older than this means the core link itself is stale. */
const CORE_STALE_MS = 1500;

function savedTheme(): Theme {
  try {
    const v = localStorage.getItem(THEME_KEY);
    if (v === "day" || v === "night" || v === "sunlight") return v;
  } catch {
    /* ignore */
  }
  return "day";
}

type Pending = PendingConfirm & { onResult: (r: Reply) => void };

type Tab = "fly" | "camera" | "overview" | "live" | "checklist" | "plan" | "fleet" | "records" | "keys";
const TAB_LABEL: Record<Tab, string> = {
  fly: tk("Fly"),
  camera: tk("Camera"),
  overview: tk("Overview"),
  live: tk("Live"),
  checklist: tk("Checklist"),
  plan: tk("Plan"),
  fleet: tk("Fleet"),
  records: tk("Records"),
  keys: tk("Keys"),
};
/** Tabs per station profile (MO-01); the first is the home view. */
const PROFILE_TABS: Record<Profile, Tab[]> = {
  pilot: ["fly", "checklist", "plan", "fleet", "records"],
  payload: ["camera", "checklist", "records"],
  commander: ["overview", "checklist", "plan", "fleet", "records"],
  viewer: ["live", "records"],
};
const AUTHORITY_TITLE: Record<AuthorityAction["kind"], string> = {
  claim: tk("Take command"),
  release: tk("Release command"),
  take_over: tk("Take over command"),
  request: tk("Request command"),
  offer: tk("Hand over command"),
  accept: tk("Accept handover"),
  decline: tk("Decline handover"),
  claim_payload: tk("Take camera control"),
  release_payload: tk("Release camera control"),
};
const PAYLOAD_TITLE: Record<PayloadCommand["kind"], string> = {
  point: tk("Point gimbal"),
  center: tk("Center gimbal"),
  look_down: tk("Look down"),
  take_photo: tk("Take photo"),
  start_recording: tk("Start recording"),
  stop_recording: tk("Stop recording"),
};
const EMPTY_DRAFT: PlanDraft = { template: null, points: [], params: {}, drawing: false };

export function App() {
  const core = useCore();
  // Display units are a station choice; every view re-renders when it changes.
  useUnitSystem();
  const { client, session, snapshot } = core;
  const [theme, setTheme] = useState<Theme>(savedTheme);
  const [selected, setSelected] = useState<number | null>(null);
  const [pending, setPending] = useState<Pending | null>(null);
  const [busy, setBusy] = useState(false);
  const [confirmError, setConfirmError] = useState<string | null>(null);
  const [last, setLast] = useState<LastResult | null>(null);
  const [now, setNow] = useState(Date.now());
  const heard = useRef(new Set<number>());
  const [sound, setSound] = useState(savedSound);
  const [tab, setTab] = useState<Tab>("fly");
  const [chosenProfile, setChosenProfile] = useState<Profile>(savedProfile);
  const [marking, setMarking] = useState(false);
  const [poiDraft, setPoiDraft] = useState<{ at: [number, number]; name: string } | null>(null);
  const [target, setTarget] = useState<Geolocated | null>(null);
  const [templates, setTemplates] = useState<TemplateInfo[]>([]);
  const [procedures, setProcedures] = useState<ProcedureInfo[]>([]);
  const [draft, setDraft] = useState<PlanDraft>(EMPTY_DRAFT);
  const [planResult, setPlanResult] = useState<PlanResult | null>(null);
  const [planError, setPlanError] = useState<string | null>(null);
  const [records, setRecords] = useState<RecordListItem[] | null>(null);
  const [record, setRecord] = useState<RecordSummary | null>(null);
  const [fleet, setFleet] = useState<{ aircraft: FleetAircraft[] | null; batteries: BatteryInfo[]; flightlens: string | null }>({
    aircraft: null,
    batteries: [],
    flightlens: null,
  });

  useEffect(() => saveProfile(chosenProfile), [chosenProfile]);
  const profile: Profile = session ? effectiveProfile(chosenProfile, session.roles) : chosenProfile;
  // Admins manage signing keys from whichever layout they use (the core checks the role).
  const isAdmin = !!session && session.roles.includes("admin");
  const tabs: Tab[] = isAdmin ? [...PROFILE_TABS[profile], "keys"] : PROFILE_TABS[profile];
  const [keys, setKeys] = useState<{ signing: boolean; keys: SigningKeyInfo[] | null }>({ signing: true, keys: null });
  // A new session (or a profile fallback) opens on that profile's home view.
  useEffect(() => {
    if (session) setTab(PROFILE_TABS[profile][0]);
  }, [session, profile]);

  // Templates and procedures, once per session.
  useEffect(() => {
    if (!session) return;
    void client.request({ type: "list_templates" }).then((r) => {
      if (r.status === "templates") {
        setTemplates(r.templates);
        setProcedures(r.procedures);
      }
    });
  }, [session, client]);

  useEffect(() => {
    try {
      localStorage.setItem(SOUND_KEY, sound ? "on" : "off");
    } catch {
      /* storage unavailable: the choice lasts until reload */
    }
  }, [sound]);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    try {
      localStorage.setItem(THEME_KEY, theme);
    } catch {
      /* ignore */
    }
  }, [theme]);

  useEffect(() => {
    const v = setInterval(() => setNow(Date.now()), 250);
    return () => clearInterval(v);
  }, []);

  // Alert tones (when sound is on): critical repeats until acknowledged; a new warning sounds once.
  useEffect(() => {
    if (!session || !sound) return;
    const v = setInterval(() => {
      const tone = toneFor(core.alerts, heard.current);
      if (tone === "critical") playCritical();
      if (tone === "warning") {
        playWarning();
        core.alerts.filter((a) => a.level === 2).forEach((a) => heard.current.add(a.id * 1000 + a.count));
      }
    }, 1500);
    return () => clearInterval(v);
  }, [core.alerts, session, sound]);

  const aircraftList = snapshot?.aircraft ?? [];
  const a = aircraftList.find((x) => x.system_id === selected) ?? aircraftList[0] ?? null;
  useEffect(() => {
    if (selected === null && aircraftList.length > 0) setSelected(aircraftList[0].system_id);
  }, [aircraftList, selected]);

  const finish = useCallback((title: string, r: Reply) => {
    if (r.status === "command_result") setLast({ title, ok: outcomeOk(r.outcome), text: `${outcomeText(r.outcome)}: ${annotateSI(tr(r.detail_tr, r.detail))}`, at: Date.now() });
    else if (r.status === "ok") setLast({ title, ok: true, text: r.detail ? annotateSI(tr(r.detail_tr, r.detail)) : t("done"), at: Date.now() });
    else if (r.status === "bookmarked")
      setLast({ title, ok: true, text: t("Bookmark {id} at {time}", { id: r.bookmark.id, time: utcClock(r.bookmark.t_utc_ms) }) + (r.bookmark.note ? `: ${r.bookmark.note}` : ""), at: Date.now() });
    else if (r.status === "error") setLast({ title, ok: false, text: tr(r.message_tr, r.message), at: Date.now() });
  }, []);

  const handleReply = useCallback(
    (title: string, r: Reply) => {
      if (r.status === "confirm_required") {
        setConfirmError(null);
        setPending({ title, confirm: r.confirm, receivedAt: Date.now(), onResult: (res) => finish(title, res) });
      } else {
        finish(title, r);
      }
    },
    [finish],
  );

  const command = async (c: FlightCommand) => {
    if (!a) return;
    setBusy(true);
    const r = await client.request({ type: "command", aircraft: a.system_id, command: c });
    setBusy(false);
    handleReply(commandTitle(c), r);
  };

  const authority = async (act: AuthorityAction) => {
    if (!a) return;
    const title = t(AUTHORITY_TITLE[act.kind]);
    setBusy(true);
    const r = await client.request({ type: "authority", aircraft: a.system_id, action: act });
    setBusy(false);
    handleReply(title, r);
  };

  const payload = async (c: PayloadCommand) => {
    if (!a) return;
    setBusy(true);
    const r = await client.request({ type: "payload", aircraft: a.system_id, command: c });
    setBusy(false);
    handleReply(t(PAYLOAD_TITLE[c.kind]), r);
  };

  const bookmark = async (note: string, tag: string | null) => {
    if (!a) return false;
    const r = await client.request({ type: "add_bookmark", aircraft: a.system_id, note, tag });
    finish(t("Bookmark"), r);
    return r.status === "bookmarked";
  };

  const addPoi = async () => {
    if (!a || !poiDraft || !poiDraft.name.trim()) return;
    const d = poiDraft;
    setPoiDraft(null);
    setMarking(false);
    await act("Mark point", { type: "add_poi", aircraft: a.system_id, lat: d.at[0], lon: d.at[1], name: d.name.trim() });
  };

  const confirm = async (reason: string | null) => {
    if (!pending) return;
    setBusy(true);
    const r = await client.request({ type: "confirm", token: pending.confirm.token, reason });
    setBusy(false);
    if (r.status === "error" && r.code === "reason_required") {
      setConfirmError(tr(r.message_tr, r.message));
      return;
    }
    pending.onResult(r);
    setPending(null);
  };

  const cancel = async () => {
    if (!pending) return;
    const p = pending;
    setPending(null);
    await client.request({ type: "cancel", token: p.confirm.token });
    setLast({ title: p.title, ok: false, text: t("Cancelled"), at: Date.now() });
  };

  const ack = (id: number) => void client.request({ type: "ack_alert", alert_id: id });

  /** Send a request; ask for confirmation when the core wants it; show the result. */
  const act = async (title: string, body: Parameters<typeof client.request>[0], after?: (r: Reply) => void) => {
    setBusy(true);
    const r = await client.request(body);
    setBusy(false);
    if (r.status === "confirm_required") {
      setConfirmError(null);
      setPending({
        title,
        confirm: r.confirm,
        receivedAt: Date.now(),
        onResult: (res) => {
          finish(title, res);
          after?.(res);
        },
      });
    } else {
      finish(title, r);
      after?.(r);
    }
  };

  const generate = async () => {
    if (!a || !draft.template) return;
    setBusy(true);
    setPlanError(null);
    const r = await client.request({
      type: "plan_mission",
      aircraft: a.system_id,
      request: { template: draft.template.id, points: draft.points, params: draft.params },
    });
    setBusy(false);
    if (r.status === "mission_planned") {
      setPlanResult({ plan: r.plan, validation: r.validation });
      setDraft({ ...draft, drawing: false });
    } else if (r.status === "error") setPlanError(tr(r.message_tr, r.message));
  };

  const applyFleet = (r: Reply) => {
    if (r.status === "fleet") setFleet({ aircraft: r.aircraft, batteries: r.batteries, flightlens: r.flightlens });
    else if (r.status === "error") setLast({ title: t("Fleet"), ok: false, text: tr(r.message_tr, r.message), at: Date.now() });
  };
  const loadFleet = async () => applyFleet(await client.request({ type: "get_fleet" }));

  const applyKeys = (title: string, r: Reply) => {
    if (r.status === "signing_keys") setKeys({ signing: r.signing, keys: r.keys });
    else finish(title, r);
  };
  const loadKeys = async () => applyKeys(t("Signing keys"), await client.request({ type: "signing_keys" }));

  const loadRecords = async () => {
    setRecords(null);
    const r = await client.request({ type: "list_records" });
    setRecords(r.status === "records" ? r.records : []);
  };

  const openRecord = async (id: string) => {
    const r = await client.request({ type: "get_record", record_id: id });
    if (r.status === "record") setRecord(r.record);
  };

  useEffect(() => {
    if (tab === "records" && session) void loadRecords();
    if (tab === "fleet" && session) void loadFleet();
    if (tab === "keys" && session) void loadKeys();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tab, session]);

  // The viewer layout is read-only, whatever the user's roles.
  const operator = !!session && session.roles.some((r) => r === "pilot" || r === "payload" || r === "commander");
  const canAck = profile !== "viewer" && operator;
  const canMark = profile !== "viewer" && operator;
  // The payload's video on the camera and watch views, when this aircraft sends any.
  const showVideo = !!a?.video && (tab === "camera" || tab === "live");
  const canBookmark = showVideo && canMark;
  // B bookmarks the video from anywhere on the camera view, except while typing. (Hooks stay
  // above the sign-in return: React needs the same hooks on every render.)
  const bookmarkRef = useRef(bookmark);
  bookmarkRef.current = bookmark;
  useEffect(() => {
    if (!canBookmark) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "b" && e.key !== "B") return;
      if (e.ctrlKey || e.metaKey || e.altKey || e.repeat) return;
      const v = e.target as HTMLElement | null;
      if (v && (v.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(v.tagName))) return;
      e.preventDefault();
      void bookmarkRef.current("", null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [canBookmark]);

  if (!session) {
    return (
      <Login client={client} conn={core.conn} coreStation={core.station} coreVersion={core.coreVersion} profile={chosenProfile} onProfile={setChosenProfile} />
    );
  }

  const pois = snapshot?.pois ?? [];
  const lastResult = last && (
    <p className={`result rail-result ${last.ok ? "ok" : "fail"}`} role="status">
      <Icon name={last.ok ? "check" : "x"} size={16} />
      <span>
        <strong>{last.title}</strong> {last.text}
      </span>
    </p>
  );
  const coreStale = core.conn !== "open" || now - core.snapshotAt > CORE_STALE_MS;

  return (
    <div className={`app ${coreStale ? "core-stale" : ""}`}>
      <StatusBar
        aircraft={a}
        all={aircraftList}
        selected={a?.system_id ?? null}
        onSelect={setSelected}
        links={snapshot?.links ?? []}
        session={session}
        now={now}
        theme={theme}
        onTheme={setTheme}
        sound={sound}
        onSound={setSound}
        onLogout={() => void client.logout()}
      />
      {coreStale && (
        <div className="banner banner-1 core-lost" role="alert">
          <Icon name="triangle" size={22} />
          <div className="banner-text">
            <p className="banner-title">{core.conn === "open" ? t("No updates from the core service") : t("Connection to the core service lost")}</p>
            <p className="banner-action">
              {t("Values on screen are frozen. The aircraft keeps flying under PX4. Reconnecting automatically; use QGroundControl if this lasts.")}
            </p>
          </div>
        </div>
      )}
      <AlertBanner alerts={core.alerts} onAck={ack} canAck={canAck} />
      {core.notices.map((n) => (
        <div key={n.id} className="notice" role="status">
          <Icon name="bell" size={18} />
          <p>{tr(n.text_tr, n.text)}</p>
          <button className="btn small" onClick={() => core.dismissNotice(n.id)}>
            {t("Dismiss")}
          </button>
        </div>
      ))}
      <main className="workspace">
        <div className="stage">
          <div className="stage-map">
            <MapView
              a={a}
              theme={theme}
              maps={core.maps}
              route={tab === "plan" && planResult ? planResult.plan.items : (a?.mission?.items ?? null)}
              pois={pois}
              target={showVideo ? (target?.point ?? null) : null}
              onClick={marking && canMark ? (pt) => setPoiDraft({ at: pt, name: "" }) : null}
              drawing={
                tab === "plan" && draft.template
                  ? {
                      shape: draft.template.draw,
                      points: draft.points,
                      active: draft.drawing,
                      onAdd: (pt) => setDraft((d) => ({ ...d, points: [...d.points, pt] })),
                    }
                  : null
              }
            />
            {showVideo && a && (
              <VideoPanel
                a={a}
                client={client}
                canMark={canMark}
                target={target}
                onTarget={setTarget}
                onMark={(p) => setPoiDraft({ at: [p.lat, p.lon], name: "" })}
                onBookmark={canBookmark ? () => void bookmark("", null) : null}
              />
            )}
          </div>
          <AlertDrawer alerts={core.alerts} log={core.log} onAck={ack} canAck={canAck} />
        </div>
        <aside className="rail" aria-label={t("Aircraft")}>
          <nav className="rail-tabs" role="tablist" aria-label={t("Station views")}>
            {tabs.map((tb) => (
              <button key={tb} role="tab" aria-selected={tab === tb} className={tab === tb ? "on" : ""} onClick={() => setTab(tb)}>
                {t(TAB_LABEL[tb])}
                {tb === "checklist" && a?.run && !a.run.closed && <span className="tab-dot" aria-label="in progress" />}
              </button>
            ))}
          </nav>
          {profile !== chosenProfile && (
            <p className="profile-fallback" role="status">
              {t("Your account has no {role} role, so this station shows the read-only viewer layout.", { role: t(PROFILES[chosenProfile].label) })}
            </p>
          )}
          {(tab === "fly" || tab === "camera" || tab === "live") && (
            <div className="rail-hud">
              <Hud a={a} />
            </div>
          )}
          {tab === "fleet" ? (
            <Fleet
              aircraft={fleet.aircraft}
              batteries={fleet.batteries}
              flightlens={fleet.flightlens}
              canMaintain={session.roles.some((r) => r === "commander" || r === "admin")}
              busy={busy}
              onRefresh={() => void loadFleet()}
              onDone={async (aircraft, item) => {
                setBusy(true);
                applyFleet(await client.request({ type: "maintenance_done", aircraft, item, note: null }));
                setBusy(false);
              }}
              onService={async (aircraft, out, note) => {
                setBusy(true);
                applyFleet(await client.request({ type: "set_in_maintenance", aircraft, in_maintenance: out, note }));
                setBusy(false);
              }}
            />
          ) : tab === "keys" ? (
            <Keys
              keys={keys.keys}
              signing={keys.signing}
              aircraft={aircraftList}
              busy={busy}
              onRefresh={() => void loadKeys()}
              onGenerate={async (aircraft) => {
                setBusy(true);
                applyKeys(t("Make key"), await client.request({ type: "generate_key", aircraft }));
                setBusy(false);
              }}
              onRotate={async (aircraft, reason) => {
                setBusy(true);
                applyKeys(t("Rotate key"), await client.request({ type: "rotate_key", aircraft, reason }));
                setBusy(false);
              }}
              onLoad={(aircraft) =>
                void act("Load signing key", { type: "signing", aircraft, action: { kind: "load_key" } }, () => void loadKeys())
              }
            />
          ) : tab === "records" ? (
            <RecordList records={records} ops={snapshot?.ops_sync} onOpen={(id) => void openRecord(id)} onRefresh={() => void loadRecords()} />
          ) : tab === "overview" ? (
            <>
              <Overview aircraft={aircraftList} selected={a?.system_id ?? null} onSelect={setSelected} />
              {a && <AuthorityPanel a={a} session={session} busy={busy} onAuthority={authority} />}
              {a && (
                <PoiList
                  pois={pois.filter((p) => p.aircraft === a.system_id)}
                  canMark={canMark}
                  marking={marking}
                  onMark={setMarking}
                  onRemove={(id) => void act("Remove point", { type: "remove_poi", id })}
                />
              )}
              {lastResult}
              {a && <WhatNextPanel items={a.what_next} />}
            </>
          ) : a ? (
            tab === "camera" ? (
              <>
                <Payload
                  a={a}
                  session={session}
                  pois={pois}
                  busy={busy}
                  marking={marking}
                  onMark={setMarking}
                  onAuthority={authority}
                  onCommand={payload}
                  onRemovePoi={(id) => void act("Remove point", { type: "remove_poi", id })}
                />
                {a.video && <Bookmarks bookmarks={a.video.bookmarks} recording={a.video.recording} canAdd={canMark} busy={busy} onAdd={bookmark} />}
                {lastResult}
                <Telemetry a={a} links={snapshot?.links ?? []} />
              </>
            ) : tab === "live" ? (
              <>
                <section className="rail-section viewer-note">
                  <p>
                    <strong>{t("Watching {aircraft}.", { aircraft: a.name })}</strong>{" "}
                    {a.authority ? t("{user} flies it from {station}.", { user: a.authority.username, station: a.authority.station }) : t("Nobody holds command.")} {t("This station is read-only.")}
                  </p>
                </section>
                {a.mission?.progress && <SurveyProgress p={a.mission.progress} name={a.mission.name} />}
                <WhatNextPanel items={a.what_next} />
                <PoiList pois={pois.filter((p) => p.aircraft === a.system_id)} canMark={false} marking={false} onMark={() => {}} onRemove={() => {}} />
                <Telemetry a={a} links={snapshot?.links ?? []} />
              </>
            ) : tab === "fly" ? (
              <>
                <Controls a={a} session={session} busy={busy} last={last} onCommand={command} onAuthority={authority} />
                {a.mission?.progress && <SurveyProgress p={a.mission.progress} name={a.mission.name} />}
                <WhatNextPanel items={a.what_next} />
                <Telemetry a={a} links={snapshot?.links ?? []} />
              </>
            ) : tab === "checklist" ? (
              <>
                <Checklist
                  a={a}
                  session={session}
                  procedures={procedures}
                  plannedMissionId={planResult?.plan.id ?? a.mission?.plan_id ?? null}
                  busy={busy}
                  onStart={(procedure, missionId) =>
                    void act("Start checklist", { type: "start_procedure", aircraft: a.system_id, procedure, mission_id: missionId })
                  }
                  onComplete={(step, value) => {
                    // The confirmation names the action it performs.
                    const kind = a.run?.phases.flatMap((p) => p.steps).find((s) => s.id === step)?.kind;
                    const title = kind === "action" ? t("Upload and verify") : kind === "signoff" ? t("Sign off") : t("Checklist step");
                    void act(title, { type: "complete_step", aircraft: a.system_id, step, value });
                  }}
                  onOverride={(step) => void act("Override step", { type: "override_step", aircraft: a.system_id, step })}
                  onClose={(outcome: MissionOutcome, reason) =>
                    void act("Close the record", { type: "close_record", aircraft: a.system_id, outcome, reason })
                  }
                  onViewRecord={(id) => void openRecord(id)}
                />
                {lastResult}
              </>
            ) : (
              <Plan
                a={a}
                templates={templates}
                draft={draft}
                setDraft={setDraft}
                result={planResult}
                busy={busy}
                error={planError}
                canPlan={session.roles.includes("pilot") || session.roles.includes("commander")}
                hasOpenRun={!!a.run && !a.run.closed}
                onGenerate={() => void generate()}
                onUpload={() => planResult && void act("Upload mission", { type: "upload_mission", aircraft: a.system_id, mission_id: planResult.plan.id })}
                onStartProcedure={() =>
                  planResult &&
                  void act("Start checklist", { type: "start_procedure", aircraft: a.system_id, procedure: procedures[0]?.id ?? "standard", mission_id: planResult.plan.id }, (r) => {
                    if (r.status === "ok") setTab("checklist");
                  })
                }
              />
            )
          ) : (
            <section className="rail-section rail-empty">
              <h3>{t("No aircraft yet")}</h3>
              <p>{t("Telemetry appears as soon as an autopilot heartbeat arrives on {links}.", { links: (snapshot?.links ?? []).map((l) => l.name).join(t(" or ")) || t("a configured link") })}</p>
            </section>
          )}
        </aside>
      </main>
      {pending && <ConfirmDialog pending={pending} onConfirm={confirm} onCancel={cancel} busy={busy} error={confirmError} />}
      {record && <RecordView r={record} onClose={() => setRecord(null)} />}
      {poiDraft && (
        <div className="modal-backdrop" onClick={() => setPoiDraft(null)}>
          <form
            className="modal"
            onClick={(e) => e.stopPropagation()}
            onSubmit={(e) => {
              e.preventDefault();
              void addPoi();
            }}
          >
            <div className="modal-head">
              <h2>{t("Mark point")}</h2>
            </div>
            <p className="modal-effect num">
              {poiDraft.at[0].toFixed(5)}, {poiDraft.at[1].toFixed(5)}
            </p>
            <label className="field">
              <span>{t("Name")}</span>
              <small>{t("Every station sees this point on its map.")}</small>
              <input value={poiDraft.name} onChange={(e) => setPoiDraft({ ...poiDraft, name: e.target.value })} maxLength={60} autoFocus required />
            </label>
            <div className="modal-actions">
              <button type="button" className="btn ghost" onClick={() => setPoiDraft(null)}>
                {t("Cancel")}
              </button>
              <button className="btn primary" disabled={!poiDraft.name.trim()}>
                {t("Mark point")}
              </button>
            </div>
          </form>
        </div>
      )}
    </div>
  );
}
