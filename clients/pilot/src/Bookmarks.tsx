// Video bookmarks (VI-04): one key press keeps the moment, with what the camera saw. A note
// and a tag are optional. They go into the recording, the mission record and the replay
// export, so the moment can be found again in FlightLens.

import { useState } from "react";
import type { Bookmark } from "@skywin/shared";
import { Icon, utcClock } from "@skywin/shared";

const TAGS = ["Target", "Vehicle", "Person", "Structure", "Damage"];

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
    <section className="rail-section" aria-label="Bookmarks">
      <div className="section-head">
        <h3>Bookmarks</h3>
        {recording ? (
          <span className="rec small-text">
            <span className="rec-dot" aria-hidden="true" /> In the recording
          </span>
        ) : (
          <span className="dim small-text">Not recording</span>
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
          <input value={note} onChange={(e) => setNote(e.target.value)} placeholder="Note (optional)" maxLength={200} aria-label="Bookmark note" />
          <div className="tag-chips" role="group" aria-label="Tag">
            {TAGS.map((t) => (
              <button key={t} type="button" className={`tag-chip ${tag === t ? "on" : ""}`} aria-pressed={tag === t} onClick={() => setTag(tag === t ? null : t)}>
                {t}
              </button>
            ))}
          </div>
          <div className="bookmark-actions">
            <button className="btn primary small" disabled={busy}>
              <Icon name="pin" size={16} /> Bookmark
            </button>
            <span className="dim small-text">
              or press <kbd>B</kbd> anywhere
            </span>
          </div>
        </form>
      )}
      {list.length === 0 ? (
        <p className="dim small-text">No bookmarks yet. Each one keeps the time, the frame and where the camera was looking.</p>
      ) : (
        <ul className="rows bookmark-rows">
          {list.map((b) => (
            <li key={b.id} className="row">
              <span className="num bookmark-time">{utcClock(b.t_utc_ms)}</span>
              <div className="row-main">
                <span className="row-title">
                  {b.tag && <span className="tag-chip static">{b.tag}</span>} {b.note || <span className="dim">No note</span>}
                </span>
                <span className="row-sub num">
                  {b.center ? `${b.center.lat.toFixed(5)}, ${b.center.lon.toFixed(5)} ±${Math.round(b.center.accuracy_m)} m` : "No ground point"} · {b.by}
                </span>
              </div>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
