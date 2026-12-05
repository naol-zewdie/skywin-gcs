// Primary flight display: attitude, heading, ground speed, altitude, climb.
// When attitude data is stale the horizon is frozen, hatched and labelled with its age.

import type { AircraftState } from "../schema/AircraftState";
import { age, heading as fmtHeading } from "../format";
import { altNum, altUnit, speedNum, speedUnit, vspeedNum, vspeedUnit } from "../units";
import { t } from "../i18n";

const W = 320;
const H = 200;
const CX = W / 2;
const CY = H / 2 + 6;
const PX_PER_DEG = 3.2;

export function Hud({ a }: { a: AircraftState | null }) {
  const roll = a?.roll_deg ?? 0;
  const pitch = a?.pitch_deg ?? 0;
  const attStale = !a || a.attitude.stale;
  const posStale = !a || a.position.stale;
  const hudStale = !a || a.hud.stale;
  const climb = a?.climb_ms ?? null;

  return (
    <svg className="hud" viewBox={`0 0 ${W} ${H}`} role="img" aria-label={t("Attitude indicator")}>
      <defs>
        <clipPath id="hud-clip">
          <rect x="0" y="0" width={W} height={H} rx="6" />
        </clipPath>
        <pattern id="hud-hatch" width="8" height="8" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
          <rect width="8" height="8" fill="rgba(0,0,0,0.35)" />
          <line x1="0" y1="0" x2="0" y2="8" stroke="rgba(255,255,255,0.25)" strokeWidth="3" />
        </pattern>
      </defs>
      <g clipPath="url(#hud-clip)">
        <g transform={`rotate(${-roll} ${CX} ${CY}) translate(0 ${pitch * PX_PER_DEG})`}>
          <rect x={-W} y={-H * 3} width={W * 3} height={H * 3 + CY} fill="var(--sky)" />
          <rect x={-W} y={CY} width={W * 3} height={H * 3} fill="var(--ground)" />
          <line x1={-W} y1={CY} x2={W * 2} y2={CY} stroke="var(--hud-line)" strokeWidth="1.5" />
          {[-20, -15, -10, -5, 5, 10, 15, 20].map((p) => {
            const y = CY - p * PX_PER_DEG;
            const half = p % 10 === 0 ? 30 : 16;
            return (
              <g key={p} stroke="var(--hud-line)" strokeWidth="1" opacity="0.85">
                <line x1={CX - half} y1={y} x2={CX + half} y2={y} />
                {p % 10 === 0 && (
                  <text x={CX + half + 6} y={y + 3.5} fill="var(--hud-line)" stroke="none" fontSize="9" className="hud-num">
                    {Math.abs(p)}
                  </text>
                )}
              </g>
            );
          })}
        </g>

        {/* Roll scale */}
        <g stroke="var(--hud-line)" strokeWidth="1.2" fill="none">
          {[-60, -45, -30, -20, -10, 0, 10, 20, 30, 45, 60].map((d) => {
            const r = 78;
            const len = d % 30 === 0 ? 9 : 5;
            const ang = ((d - 90) * Math.PI) / 180;
            return (
              <line
                key={d}
                x1={CX + r * Math.cos(ang)}
                y1={CY + r * Math.sin(ang)}
                x2={CX + (r - len) * Math.cos(ang)}
                y2={CY + (r - len) * Math.sin(ang)}
              />
            );
          })}
        </g>
        <polygon
          transform={`rotate(${-roll} ${CX} ${CY})`}
          points={`${CX},${CY - 68} ${CX - 5},${CY - 60} ${CX + 5},${CY - 60}`}
          fill="var(--hud-line)"
        />

        {/* Fixed aircraft symbol */}
        <g stroke="#ffd24a" strokeWidth="3" fill="none" strokeLinecap="round">
          <polyline points={`${CX - 46},${CY} ${CX - 16},${CY} ${CX - 8},${CY + 8}`} />
          <polyline points={`${CX + 46},${CY} ${CX + 16},${CY} ${CX + 8},${CY + 8}`} />
          <circle cx={CX} cy={CY} r="2" fill="#ffd24a" />
        </g>

        {attStale && (
          <g>
            <rect x="0" y="0" width={W} height={H} fill="url(#hud-hatch)" />
            <rect x={CX - 92} y={CY - 14} width="184" height="24" rx="4" fill="rgba(0,0,0,0.75)" />
            <text x={CX} y={CY + 2.5} textAnchor="middle" fill="#fff" fontSize="11" fontWeight="600">
              {a?.attitude.age_ms == null ? t("No attitude data") : t("Attitude {age} old", { age: age(a.attitude.age_ms) })}
            </text>
          </g>
        )}

        {/* Heading */}
        <g>
          <rect x={CX - 26} y="6" width="52" height="20" rx="3" fill="rgba(0,0,0,0.55)" />
          <text x={CX} y="20" textAnchor="middle" fill={posStale ? "#aaa" : "#fff"} fontSize="12" className="hud-num">
            {fmtHeading(a?.heading_deg ?? a?.yaw_deg)}
          </text>
        </g>

        {/* Speed (left) and altitude (right) */}
        <g className="hud-num" fontSize="12">
          <rect x="6" y={CY - 15} width="70" height="30" rx="3" fill="rgba(0,0,0,0.55)" />
          <text x="12" y={CY - 3} fill="#bbb" fontSize="8">{t("Speed")} {speedUnit()}</text>
          <text x="12" y={CY + 10} fill={hudStale ? "#999" : "#fff"} fontSize="13">{speedNum(a?.groundspeed_ms, 1)}</text>

          <rect x={W - 82} y={CY - 15} width="76" height="30" rx="3" fill="rgba(0,0,0,0.55)" />
          <text x={W - 76} y={CY - 3} fill="#bbb" fontSize="8">{t("Altitude")} {altUnit()}</text>
          <text x={W - 76} y={CY + 10} fill={posStale ? "#999" : "#fff"} fontSize="13">{altNum(a?.alt_rel_m, 1)}</text>

          <rect x={W - 82} y={CY + 20} width="76" height="18" rx="3" fill="rgba(0,0,0,0.45)" />
          <text x={W - 76} y={CY + 33} fill={hudStale ? "#999" : "#fff"} fontSize="11">
            {`${t("Climb")} ${vspeedNum(climb, 1)}${climb === null ? "" : ` ${vspeedUnit()}`}`}
          </text>
        </g>
      </g>
    </svg>
  );
}
