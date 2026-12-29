import { useCallback, useSyncExternalStore } from "react";
import type { HarnessKind, SessionFilter, SessionSort } from "../api";
import type { StepFilter } from "./episodes";

export type View = "trajectory" | "lineage" | "cohort";
export type Source = "all" | "live" | HarnessKind;

/** Everything needed to restore the screen. Lives in the URL hash. */
export interface Route {
  view: View;
  session: string | null;
  step: number | null;
  show: StepFilter;
  source: Source;
  dataset: string | null;
  model: string | null;
  /** A project's directory. Empty means trajectories without one. */
  project: string | null;
  sort: SessionSort;
  errors: boolean;
  children: boolean;
}

const DEFAULTS: Route = {
  view: "trajectory",
  session: null,
  step: null,
  show: "all",
  source: "all",
  dataset: null,
  model: null,
  project: null,
  sort: "started_at_ms",
  errors: false,
  children: false,
};

export function parseRoute(hash: string): Route {
  const [path = "", search = ""] = hash.replace(/^#\/?/, "").split("?");
  const [view, session] = path.split("/");
  const p = new URLSearchParams(search);
  return {
    view: view === "lineage" || view === "cohort" ? view : "trajectory",
    session: session ? decodeURIComponent(session) : null,
    step: p.has("step") ? Number(p.get("step")) : null,
    show: (p.get("show") as StepFilter) ?? DEFAULTS.show,
    source: (p.get("source") as Source) ?? DEFAULTS.source,
    dataset: p.get("dataset"),
    model: p.get("model"),
    project: p.get("project"),
    sort: (p.get("sort") as SessionSort) ?? DEFAULTS.sort,
    errors: p.has("errors"),
    children: p.has("children"),
  };
}

export function formatRoute(r: Route): string {
  const p = new URLSearchParams();
  for (const key of ["step", "show", "source", "dataset", "model", "project", "sort", "errors", "children"] as const)
    if (r[key] !== DEFAULTS[key] && r[key] != null) p.set(key, String(r[key]));
  const query = p.toString();
  return `#/${r.view}${r.session ? `/${encodeURIComponent(r.session)}` : ""}${query ? `?${query}` : ""}`;
}

export function sessionFilter(r: Route): SessionFilter {
  return {
    ...(r.source === "live" ? { status: "running" } : r.source !== "all" ? { harnesses: [r.source] } : {}),
    ...(r.dataset ? { dataset_name: r.dataset } : {}),
    ...(r.model ? { model: r.model } : {}),
    ...(r.project != null ? { project: r.project } : {}),
    ...(r.errors ? { has_errors: true } : {}),
    only_roots: !r.children,
    sort_by: r.sort,
  };
}

const subscribe = (onChange: () => void) => {
  window.addEventListener("hashchange", onChange);
  window.addEventListener("popstate", onChange);
  return () => {
    window.removeEventListener("hashchange", onChange);
    window.removeEventListener("popstate", onChange);
  };
};

export type Navigate = (patch: Partial<Route>, replace?: boolean) => void;

export function useRoute(): [Route, Navigate] {
  const hash = useSyncExternalStore(subscribe, () => location.hash);
  const navigate = useCallback<Navigate>((patch, replace = false) => {
    const next = formatRoute({ ...parseRoute(location.hash), ...patch });
    if (next === location.hash) return;
    history[replace ? "replaceState" : "pushState"](null, "", next);
    window.dispatchEvent(new PopStateEvent("popstate"));
  }, []);
  return [parseRoute(hash), navigate];
}
