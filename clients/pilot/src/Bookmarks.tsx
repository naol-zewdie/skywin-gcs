// Video bookmarks (VI-04): one key press keeps the moment, with what the camera saw. A note
// and a tag are optional. They go into the recording, the mission record and the replay
// export, so the moment can be found again in FlightLens.

import { useState } from "react";
import type { Bookmark } from "@skywin/shared";
import { t, tk, Icon, utcClock } from "@skywin/shared";

// Tags are stored in English (records and exports stay comparable); shown translated.
const TAGS = [tk("Target"), tk("Vehicle"), tk("Person"), tk("Structure"), tk("Damage")];

export function Bookmarks({
  bookmarks,
  recording,
  canAdd,
  busy,
  onAdd,
}: {
  bookmarks: Bookmark[];
  recording: boolean;
  canAdd: boolean;
  busy: boolean;
  onAdd: (note: string, tag: string | null) => Promise<boolean>;
}) {
  const [note, setNote] = useState("");
  const [tag, setTag] = useState<string | null>(null);
  const add = async () => {
    if (await onAdd(note, tag)) {
      setNote("");
      setTag(null);
    }
  };
  const list = [...bookmarks].reverse();

  return (
    <section className="rail-section" aria-label={t("Bookmarks")}>
      <div className="section-head">
        <h3>{t("Bookmarks")}</h3>
        {recording ? (
          <span className="rec small-text">
            <span className="rec-dot" aria-hidden="true" /> {t("In the recording")}
          </span>
        ) : (
          <span className="dim small-text">{t("Not recording")}</span>
        )}
      </div>
      {canAdd && (
        <form
          className="bookmark-form"
          onSubmit={(e) => {
            e.preventDefault();
            void add();
          }}
        >
          <input value={note} onChange={(e) => setNote(e.target.value)} placeholder={t("Note (optional)")} maxLength={200} aria-label={t("Bookmark note")} />
          <div className="tag-chips" role="group" aria-label={t("Tag")}>
            {TAGS.map((tg) => (
              <button key={tg} type="button" className={`tag-chip ${tag === tg ? "on" : ""}`} aria-pressed={tag === tg} onClick={() => setTag(tag === tg ? null : tg)}>
                {t(tg)}
              </button>
            ))}
          </div>
          <div className="bookmark-actions">
            <button className="btn primary small" disabled={busy}>
              <Icon name="pin" size={16} /> {t("Bookmark")}
            </button>
            <span className="dim small-text">
              or press <kbd>B</kbd> anywhere
            </span>
          </div>
        </form>
      )}
      {list.length === 0 ? (
        <p className="dim small-text">{t("No bookmarks yet. Each one keeps the time, the frame and where the camera was looking.")}</p>
      ) : (
        <ul className="rows bookmark-rows">
          {list.map((b) => (
            <li key={b.id} className="row">
              <span className="num bookmark-time">{utcClock(b.t_utc_ms)}</span>
              <div className="row-main">
                <span className="row-title">
                  {b.tag && <span className="tag-chip static">{t(b.tag)}</span>} {b.note || <span className="dim">{t("No note")}</span>}
                </span>
                <span className="row-sub num">
                  {b.center ? `${b.center.lat.toFixed(5)}, ${b.center.lon.toFixed(5)} ±${Math.round(b.center.accuracy_m)} m` : t("No ground point")} · {b.by}
                </span>
              </div>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
