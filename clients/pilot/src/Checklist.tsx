// Guided procedure (PR-01..03): phases unlock in order; each step shows who must do it.
// Automatic checks fill in from telemetry. Overrides are for the override role only.

import { useState } from "react";
import type { AircraftState, MissionOutcome, PhaseState, ProcedureInfo, Role, SessionInfo, StepState } from "@skywin/shared";
import { t, tk, Icon, utcClock } from "@skywin/shared";

const OUTCOME_LABEL: Record<string, string> = { completed: tk("Completed"), partial: tk("Partial"), aborted: tk("Aborted") };
const ROLE: Record<Role, string> = { pilot: tk("Pilot"), payload: tk("Payload"), commander: tk("Commander"), observer: tk("Observer"), admin: tk("Admin") };

function StepIcon({ s }: { s: StepState }) {
  if (s.status === "passed") return <Icon name="check" size={18} className="t-ok" title={t("Done")} />;
  if (s.status === "overridden") return <Icon name="triangle" size={18} className="t-crit" title={t("Overridden")} />;
  if (s.status === "failed" || s.live === "fail") return <Icon name="x" size={18} className="t-crit" title={t("Failed")} />;
  return <span className="step-open" aria-label={t("Open")} />;
}

function StepRow({
  s,
  locked,
  gated,
  session,
  overrideRole,
  closed,
  onComplete,
  onOverride,
}: {
  s: StepState;
  locked: boolean;
  /** The phase gates commands: its automatic checks are re-checked live at launch. */
  gated: boolean;
  session: SessionInfo;
  overrideRole: Role;
  closed: boolean;
  onComplete: (id: string, value: number | null) => void;
  onOverride: (id: string) => void;
}) {
  const [value, setValue] = useState("");
  const mine = session.roles.includes(s.role);
  const open = !closed && !locked && (s.status === "pending" || s.status === "failed");
  // Override is the path for a step that cannot pass: a failed step, an automatic check that
  // is not passing, or a gating check that passed earlier (it is re-checked at launch).
  const stuck = s.status === "failed" || (s.kind === "auto" && s.status === "pending" && s.live !== null && s.live !== "pass");
  const canOverride =
    !closed && !locked && session.roles.includes(overrideRole) && (stuck || (gated && s.kind === "auto" && s.status === "passed"));
  return (
    <li className={`step step-${s.status} ${locked ? "is-locked" : ""}`}>
      <StepIcon s={s} />
      <div className="step-main">
        <div className="step-title">
          <span>{t(s.text)}</span>
          <span className="role">{s.kind === "auto" ? t("Automatic") : t(ROLE[s.role])}</span>
        </div>
        {s.detail && (s.kind === "auto" || s.status !== "passed") && <p className="step-detail">{s.detail}</p>}
        {s.status === "overridden" && (
          <p className="step-override">
            {t("Overridden by {who}: {reason}", { who: s.by ?? "?", reason: s.override_reason ?? "" })}
          </p>
        )}
        {(s.status === "passed" || s.status === "failed") && s.by && s.kind !== "auto" && (
          <p className="step-by">
            {s.value != null && (
              <strong className="num">
                {s.value} {s.unit}{" "}
              </strong>
            )}
            {s.by}
            {s.at_utc_ms && <> {t("at {time}", { time: utcClock(s.at_utc_ms) })}</>}
          </p>
        )}
        {open && mine && s.kind !== "auto" && (
          <div className="step-actions">
            {s.kind === "value" && (
              <span className="value-input">
                <input
                  type="number"
                  className="num"
                  value={value}
                  onChange={(e) => setValue(e.target.value)}
                  aria-label={t(s.text)}
                  placeholder={s.min != null && s.max != null ? `${s.min}–${s.max}` : ""}
                />
                {s.unit && <span className="unit">{s.unit}</span>}
              </span>
            )}
            <button
              className={`btn small ${s.kind === "signoff" || s.kind === "action" ? "primary" : ""}`}
              disabled={s.kind === "value" && value.trim() === ""}
              onClick={() => onComplete(s.id, s.kind === "value" ? Number(value) : null)}
            >
              {s.kind === "manual" ? t("Mark done") : s.kind === "value" ? t("Save") : s.kind === "signoff" ? t("Sign off") : t("Upload and verify")}
            </button>
          </div>
        )}
        {open && !mine && s.kind !== "auto" && <p className="step-detail">{t("Waiting for: {role}", { role: t(ROLE[s.role]) })}</p>}
        {canOverride && (
          <button className="link-btn" onClick={() => onOverride(s.id)}>
            {t("Override")}
          </button>
        )}
      </div>
    </li>
  );
}

function Phase({ p, ...rest }: { p: PhaseState } & Omit<Parameters<typeof StepRow>[0], "s" | "locked" | "gated">) {
  const done = p.steps.filter((s) => s.status === "passed" || s.status === "overridden").length;
  const gated = p.gates.length > 0;
  return (
    <section className={`phase ${p.locked ? "is-locked" : ""} ${p.complete ? "is-complete" : ""}`}>
      <header className="phase-head">
        <h4>{t(p.name)}</h4>
        {p.gates.length > 0 && <span className="tag">{t("Gates {commands}", { commands: p.gates.join(", ") })}</span>}
        <span className="phase-count num">
          {p.complete ? <Icon name="check" size={16} className="t-ok" /> : p.locked ? <Icon name="lock" size={14} /> : null}
          {done}/{p.steps.length}
        </span>
      </header>
      {/* Open phases show every step; finished ones keep only overrides in view, except
          gating phases, whose checks matter again at launch. */}
      {!p.locked && (!p.complete || gated) && (
        <ul className="steps">
          {p.steps.map((s) => (
            <StepRow key={s.id} s={s} locked={p.locked} gated={gated} {...rest} />
          ))}
        </ul>
      )}
      {p.complete && !gated && p.steps.some((s) => s.status === "overridden") && (
        <ul className="steps">
          {p.steps
            .filter((s) => s.status === "overridden")
            .map((s) => (
              <StepRow key={s.id} s={s} locked={p.locked} gated={gated} {...rest} />
            ))}
        </ul>
      )}
    </section>
  );
}

export function Checklist({
  a,
  session,
  procedures,
  plannedMissionId,
  busy,
  onStart,
  onComplete,
  onOverride,
  onClose,
  onViewRecord,
}: {
  a: AircraftState;
  session: SessionInfo;
  procedures: ProcedureInfo[];
  plannedMissionId: string | null;
  busy: boolean;
  onStart: (procedure: string, missionId: string | null) => void;
  onComplete: (step: string, value: number | null) => void;
  onOverride: (step: string) => void;
  onClose: (outcome: MissionOutcome, reason: string | null) => void;
  onViewRecord: (id: string) => void;
}) {
  const run = a.run;
  const [outcome, setOutcome] = useState<MissionOutcome>("completed");
  const [reason, setReason] = useState("");
  const flyer = session.roles.includes("pilot") || session.roles.includes("commander");

  if (!run || run.closed) {
    return (
      <section className="rail-section">
        {run?.closed && (
          <div className="closed-note">
            <Icon name="check" size={18} className="t-ok" />
            <div>
              <strong>{t("Record closed as {outcome}", { outcome: run.outcome ? t(OUTCOME_LABEL[run.outcome] ?? run.outcome) : "?" })}</strong>
              <button className="link-btn" onClick={() => onViewRecord(run.record_id)}>
                {t("View the mission record")}
              </button>
            </div>
          </div>
        )}
        <h3>{t("Start a checklist")}</h3>
        <p className="dim small">
          {t("The checklist guides the flight from pre-flight to sign-off and creates the mission record.")}
          {" "}
          {plannedMissionId ? t("It will use the mission you planned.") : t("Plan a mission first to include its upload and checks.")}
        </p>
        {procedures.map((p) => (
          <button key={p.id} className="btn primary wide-sm" disabled={!flyer || busy} onClick={() => onStart(p.id, plannedMissionId)}>
            {t("Start {name}", { name: t(p.name) })}
          </button>
        ))}
        {!flyer && <p className="dim small">{t("Pilots and commanders start checklists.")}</p>}
      </section>
    );
  }

  const closer = session.roles.includes(run.override_role);
  return (
    <>
      <section className="rail-section run-head">
        <div>
          <strong>{t(run.procedure_name)}</strong>
          <span className="dim small">
            {t("Version {version}, record {id}", { version: run.procedure_version, id: run.record_id })}
          </span>
        </div>
      </section>
      <div className="phases">
        {run.phases.map((p) => (
          <Phase key={p.id} p={p} session={session} overrideRole={run.override_role} closed={run.closed} onComplete={onComplete} onOverride={onOverride} />
        ))}
      </div>
      {closer && (
        <section className="rail-section">
          <h3>{t("Close the record")}</h3>
          <div className="outcomes" role="radiogroup" aria-label={t("Outcome")}>
            {(["completed", "partial", "aborted"] as MissionOutcome[]).map((o) => (
              <button key={o} role="radio" aria-checked={outcome === o} className={outcome === o ? "on" : ""} onClick={() => setOutcome(o)}>
                {t(OUTCOME_LABEL[o])}
              </button>
            ))}
          </div>
          {outcome !== "completed" && (
            <label className="field">
              <span>{t("Why")}</span>
              <textarea rows={2} value={reason} onChange={(e) => setReason(e.target.value)} />
            </label>
          )}
          <button className="btn wide-sm" disabled={busy || (outcome !== "completed" && reason.trim().length < 3)} onClick={() => onClose(outcome, reason.trim() || null)}>
            {t("Close the record")}
          </button>
        </section>
      )}
    </>
  );
}
