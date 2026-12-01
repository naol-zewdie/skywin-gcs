import { useCallback, useEffect, useRef, useState } from "react";

export type Load<T> = {
  data: T | null;
  error: string | null;
  loading: boolean;
  /** When the data shown was fetched; the page says how old it is. */
  at: number | null;
  reload: () => void;
};

/**
 * Fetch on mount, whenever `deps` change, and every `everyMs`. A failed refresh keeps the last
 * data on screen, marked with its age and the error, rather than blanking the page.
 */
export function useLoad<T>(fetcher: () => Promise<T>, deps: unknown[], everyMs = 30_000): Load<T> {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [at, setAt] = useState<number | null>(null);
  const seq = useRef(0);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const run = useCallback(fetcher, deps);

  const reload = useCallback(() => {
    const mine = ++seq.current;
    setLoading(true);
    run().then(
      (d) => {
        if (mine !== seq.current) return;
        setData(d);
        setError(null);
        setAt(Date.now());
        setLoading(false);
      },
      (e) => {
        if (mine !== seq.current) return;
        setError(e instanceof Error ? e.message : String(e));
        setLoading(false);
      },
    );
  }, [run]);

  useEffect(() => {
    setData(null);
    setAt(null);
    reload();
    if (!everyMs) return;
    const t = setInterval(reload, everyMs);
    return () => clearInterval(t);
  }, [reload, everyMs]);

  return { data, error, loading, at, reload };
}

/** Re-render every `ms` so "4 min ago" stays true. */
export function useNow(ms = 15_000): number {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), ms);
    return () => clearInterval(t);
  }, [ms]);
  return now;
}
