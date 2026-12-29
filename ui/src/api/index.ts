import type { SessionFilter, SessionListResponse, StratumApi } from "./types";

export type * from "./types";

export const isTauri = () => "__TAURI_INTERNALS__" in window;

/** Loaded once at startup so the sample trajectories stay out of the desktop bundle's hot path. */
export async function loadApi(): Promise<StratumApi> {
  return isTauri() ? (await import("./tauri")).tauriApi : (await import("./mock")).createMockApi();
}

/** The backend returns at most 1000 sessions per call. */
const MAX_PAGE = 1000;

/** The first `count` sessions of a filter, fetched in as many pages as that takes. */
export async function listSessions(api: StratumApi, filter: SessionFilter, count: number): Promise<SessionListResponse> {
  const first = await api.listSessions({ ...filter, limit: Math.min(count, MAX_PAGE), offset: 0 });
  const wanted = Math.min(count, first.total);
  const rest: Promise<SessionListResponse>[] = [];
  for (let offset = MAX_PAGE; offset < wanted; offset += MAX_PAGE)
    rest.push(api.listSessions({ ...filter, limit: Math.min(wanted - offset, MAX_PAGE), offset }));
  // A session that starts between two pages shifts the rest down by one, so drop repeats.
  const byId = new Map([first, ...(await Promise.all(rest))].flatMap((page) => page.sessions).map((s) => [s.id, s]));
  return { sessions: [...byId.values()], total: first.total };
}
