// Coverage trail (MD-03): past camera footprints, kept for a while and faded with age, so the
// operator sees where the camera has already looked. Each station keeps its own trail from
// the snapshots it receives; it starts empty when the station opens.

type Feature = GeoJSON.Feature;

/** A footprint ring as [lon, lat] corners, stamped with when it was seen (ms). */
export interface TrailEntry {
  at: number;
  ring: [number, number][];
}

/** Keep one footprint every 2 s, for 2 minutes. */
export const TRAIL_EVERY_MS = 2000;
export const TRAIL_KEEP_MS = 120_000;

/** Add the current footprint (corners as [lat, lon], null where a ray misses the ground)
 *  when it is complete and the last kept one is old enough; drop entries past the age limit.
 *  Returns the same array when nothing changed. */
export function addFootprint(trail: TrailEntry[], footprint: ([number, number] | null)[] | null | undefined, now: number): TrailEntry[] {
  let out = trail;
  const last = trail[trail.length - 1];
  const complete = footprint && footprint.length === 4 && footprint.every((c) => c);
  if (complete && (!last || now - last.at >= TRAIL_EVERY_MS)) {
    out = [...trail, { at: now, ring: footprint.map((c) => [c![1], c![0]] as [number, number]) }];
  }
  const fresh = out.findIndex((e) => now - e.at <= TRAIL_KEEP_MS);
  if (fresh === -1) return out.length ? [] : out;
  return fresh > 0 ? out.slice(fresh) : out;
}

/** Polygons with a `fade` property: 1 for the newest, towards 0 at the age limit. */
export function trailFeatures(trail: TrailEntry[], now: number): Feature[] {
  return trail.map((e) => ({
    type: "Feature",
    properties: { fade: Math.max(0, 1 - (now - e.at) / TRAIL_KEEP_MS) },
    geometry: { type: "Polygon", coordinates: [[...e.ring, e.ring[0]]] },
  }));
}
