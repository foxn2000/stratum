import { useCallback, useEffect, useRef, useState } from "react";

export interface Async<T> {
  data: T | null;
  error: string | null;
  loading: boolean;
  reload: () => void;
}

/** Runs `load` when `key` changes. Keeps the previous data until the next arrives, and drops stale replies. */
export function useAsync<T>(load: (() => Promise<T>) | null, key: string): Async<T> {
  const [state, setState] = useState<Omit<Async<T>, "reload">>({ data: null, error: null, loading: !!load });
  const [version, setVersion] = useState(0);
  const latest = useRef(load);
  latest.current = load;

  useEffect(() => {
    const run = latest.current;
    if (!run) return setState({ data: null, error: null, loading: false });
    let current = true;
    setState((s) => ({ ...s, loading: true }));
    run().then(
      (data) => current && setState({ data, error: null, loading: false }),
      (e: unknown) => current && setState((s) => ({ ...s, error: errorMessage(e), loading: false })),
    );
    return () => {
      current = false;
    };
  }, [key, version]);

  return { ...state, reload: useCallback(() => setVersion((v) => v + 1), []) };
}

export const errorMessage = (e: unknown) => (e instanceof Error ? e.message : String(e));

export function useDebounced<T>(value: T, ms: number): T {
  const [settled, setSettled] = useState(value);
  useEffect(() => {
    const t = setTimeout(() => setSettled(value), ms);
    return () => clearTimeout(t);
  }, [value, ms]);
  return settled;
}

/** At most one call per `ms`, with a trailing call so the last update is never lost. */
export function useThrottled(fn: () => void, ms: number): () => void {
  const latest = useRef(fn);
  latest.current = fn;
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(timer.current), []);
  return useCallback(() => {
    timer.current ??= setTimeout(() => {
      timer.current = undefined;
      latest.current();
    }, ms);
  }, [ms]);
}

/** A preference kept in localStorage. Unreadable or blocked storage falls back to `initial` and never throws. */
export function useStored<T extends string | number | boolean>(key: string, initial: T): [T, (v: T) => void] {
  const [value, setValue] = useState<T>(() => {
    try {
      const stored: unknown = JSON.parse(localStorage.getItem(key) ?? "null");
      return typeof stored === typeof initial ? (stored as T) : initial;
    } catch {
      return initial;
    }
  });
  const set = useCallback(
    (v: T) => {
      setValue(v);
      try {
        localStorage.setItem(key, JSON.stringify(v));
      } catch {
        // The choice still applies until the window closes.
      }
    },
    [key],
  );
  return [value, set];
}

/** Reads text aloud, one utterance at a time. Null where the browser has no speech engine. Unmounting stops it. */
export function useSpeech(): { speaking: boolean; speak: (text: string, lang: string) => void; stop: () => void } | null {
  const [speaking, setSpeaking] = useState(false);
  const current = useRef<SpeechSynthesisUtterance | null>(null);
  const stop = useCallback(() => {
    if (!current.current) return;
    current.current = null;
    setSpeaking(false);
    speechSynthesis.cancel();
  }, []);
  useEffect(() => stop, [stop]);
  if (!("speechSynthesis" in window)) return null;

  const speak = (text: string, lang: string) => {
    stop();
    const utterance = new SpeechSynthesisUtterance(text);
    utterance.lang = lang;
    // A cancelled utterance reports its end late, when another may already be playing.
    // `stop` clears `current` before it cancels, so an error raised by the cancel itself ends here.
    utterance.onend = utterance.onerror = () => {
      if (current.current === utterance) stop();
    };
    current.current = utterance;
    setSpeaking(true);
    speechSynthesis.speak(utterance);
  };
  return { speaking, speak, stop };
}

type Keymap = Record<string, (e: KeyboardEvent) => void>;

/** Window-level shortcuts. "mod+k" is Cmd on macOS, Ctrl elsewhere. Plain keys are ignored while typing. */
export function useHotkeys(keymap: Keymap, enabled = true) {
  const latest = useRef(keymap);
  latest.current = keymap;
  useEffect(() => {
    if (!enabled) return;
    const onKey = (e: KeyboardEvent) => {
      const mod = e.metaKey || e.ctrlKey;
      if (e.altKey || e.isComposing || e.defaultPrevented) return;
      const target = e.target as HTMLElement;
      const typing = target.matches?.("input, textarea, select");
      if (typing && !mod) return;
      // Let a focused control keep its own activation keys.
      if ((e.key === "Enter" || e.key === " ") && target.closest?.("button, a, [role=slider]")) return;
      const action = latest.current[`${mod ? "mod+" : ""}${e.key.length === 1 && !e.shiftKey ? e.key.toLowerCase() : e.key}`];
      if (!action) return;
      e.preventDefault();
      action(e);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [enabled]);
}
