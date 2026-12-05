// Mission planning (MD-01): pick a template, draw on the map, set parameters, check the plan.
// Nothing reaches the aircraft from here except through "Upload", which the core confirms.

import type { AircraftState, CheckStatus, MissionPlan, ParamSpec, TemplateInfo, ValidationReport } from "@skywin/shared";
import { t, tk, tr, annotateSI, Icon, distance } from "@skywin/shared";

export interface PlanDraft {
  template: TemplateInfo | null;
  points: [number, number][];
  params: Record<string, number>;
  drawing: boolean;
}

export interface PlanResult {
  plan: MissionPlan;
  validation: ValidationReport;
}

const CHECK_ICON: Record<CheckStatus, "check" | "x" | "circle"> = { pass: "check", fail: "x", unknown: "circle" };

const DRAW_HINT: Record<string, string> = {
  area: tk("Click the map to add the corners of the area."),
  points: tk("Click the map to add the points to visit."),
  line: tk("Click the map to add the points along the corridor."),
};

function Param({ spec, value, onChange }: { spec: ParamSpec; value: number; onChange: (v: number) => void }) {
  return (
    <label className="param">
      <span>{t(spec.label)}</span>
      <span className="stepper">
        <button type="button" onClick={() => onChange(Math.max(spec.min, value - spec.step))} aria-label={t("Lower {what}", { what: spec.label })}>
          −
        </button>
        <input
          type="number"
          className="num"
          min={spec.min}
          max={spec.max}
          step={spec.step}
          value={value}
          onChange={(e) => onChange(Number(e.target.value))}
          aria-label={t(spec.label)}
        />
        {spec.unit && <span className="unit">{spec.unit}</span>}
        <button type="button" onClick={() => onChange(Math.min(spec.max, value + spec.step))} aria-label={t("Raise {what}", { what: spec.label })}>
          +
        </button>
      </span>
    </label>
  );
}

export function Plan({
  a,
  templates,
  draft,
  setDraft,
  result,
  busy,
  error,
  canPlan,
  hasOpenRun,
  onGenerate,
  onUpload,
  onStartProcedure,
}: {
  a: AircraftState;
  templates: TemplateInfo[];
  draft: PlanDraft;
  setDraft: (d: PlanDraft) => void;
  result: PlanResult | null;
  busy: boolean;
  error: string | null;
  canPlan: boolean;
  hasOpenRun: boolean;
  onGenerate: () => void;
  onUpload: () => void;
  onStartProcedure: () => void;
}) {
  const tpl = draft.template;
  const choose = (tpl: TemplateInfo) =>
    setDraft({ template: tpl, points: [], params: Object.fromEntries(tpl.params.map((p) => [p.key, p.default])), drawing: true });
  const enough = !!tpl && draft.points.length >= tpl.min_points;
  const status = a.mission;
  const current = result && status?.plan_id === result.plan.id ? status : null;

  if (!canPlan) {
    return (
      <section className="rail-section">
        <h3>{t("Mission planning")}</h3>
        <p className="dim small">{t("Pilots and commanders plan missions. You can see the planned route on the map.")}</p>
      </section>
    );
  }

  return (
    <>
      <section className="rail-section">
        <h3>{t("Mission type")}</h3>
        <div className="choices" role="radiogroup" aria-label={t("Mission type")}>
          {templates.map((tpl) => (
            <button key={tpl.id} role="radio" aria-checked={tpl?.id === tpl.id} className={`choice ${tpl?.id === tpl.id ? "on" : ""}`} onClick={() => choose(tpl)}>
              <strong>{t(tpl.name)}</strong>
              <span>{t(tpl.description)}</span>
            </button>
          ))}
        </div>
      </section>

      {tpl && (
        <section className="rail-section">
          <div className="section-head">
            <h3>{t("On the map")}</h3>
            <span className="dim small">
              {t("{n} of at least {min}", { n: draft.points.length, min: tpl.min_points })}
            </span>
          </div>
          <p className="dim small">
            {draft.drawing ? t(DRAW_HINT[tpl.draw] ?? "Click the map to add the points to visit.") : t("Drawing paused. Resume to add more points.")}
          </p>
          <div className="row-buttons">
            <button className="btn small" onClick={() => setDraft({ ...draft, drawing: !draft.drawing })}>
              {draft.drawing ? t("Pause drawing") : t("Resume drawing")}
            </button>
            <button className="btn small" disabled={draft.points.length === 0} onClick={() => setDraft({ ...draft, points: draft.points.slice(0, -1) })}>
              {t("Undo last point")}
            </button>
            <button className="btn small" disabled={draft.points.length === 0} onClick={() => setDraft({ ...draft, points: [] })}>
              {t("Clear")}
            </button>
          </div>

          <h3>{t("Settings")}</h3>
          {tpl.params.map((p) => (
            <Param key={p.key} spec={p} value={draft.params[p.key] ?? p.default} onChange={(v) => setDraft({ ...draft, params: { ...draft.params, [p.key]: v } })} />
          ))}
          {error && (
            <p className="form-error" role="alert">
              {error}
            </p>
          )}
          <button className="btn primary wide-sm" disabled={!enough || busy} onClick={onGenerate}>
            {busy ? t("Planning…") : t("Plan and check")}
          </button>
        </section>
      )}

      {result && (
        <section className="rail-section">
          <div className="section-head">
            <h3>{t(result.plan.template_name)}</h3>
            <span className={`tag ${result.validation.ok ? "tag-ok" : "tag-crit"}`}>{result.validation.ok ? t("Ready to upload") : t("Needs changes")}</span>
          </div>
          <dl className="facts">
            <div>
              <dt>{t("Distance")}</dt>
              <dd className="num">{distance(result.plan.length_m)}</dd>
            </div>
            <div>
              <dt>{t("Flight time")}</dt>
              <dd className="num">{t("about {n} min", { n: Math.round(result.plan.duration_s / 60) })}</dd>
            </div>
            <div>
              <dt>{t("Mission items")}</dt>
              <dd className="num">{result.plan.items.length}</dd>
            </div>
          </dl>
          <ul className="checks">
            {result.validation.checks.map((c) => (
              <li key={c.name} className={`check-${c.status}`}>
                <Icon name={CHECK_ICON[c.status]} size={16} />
                <div>
                  <strong>{tr(c.name_tr, c.name)}</strong>
                  <span>{annotateSI(tr(c.detail_tr, c.detail))}</span>
                </div>
              </li>
            ))}
          </ul>
          {current?.uploaded && (
            <p className={`result ${current.verified ? "ok" : "fail"}`} role="status">
              <Icon name={current.verified ? "check" : "x"} size={16} />
              <span>{current.verified ? t("On the aircraft and verified") : current.detail}</span>
            </p>
          )}
          <div className="row-buttons">
            {!hasOpenRun && (
              <button className="btn primary" disabled={!result.validation.ok || busy} onClick={onStartProcedure}>
                {t("Start checklist with this mission")}
              </button>
            )}
            <button className="btn" disabled={!result.validation.ok || busy} onClick={onUpload}>
              {t("Upload now")}
            </button>
          </div>
        </section>
      )}
    </>
  );
}
