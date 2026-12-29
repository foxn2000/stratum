import type { ProjectSummary, SessionSummary } from "./types";

/** Backslashes become slashes and trailing slashes go except at a root (`/`, `C:/`), as the backend does. Empty means no directory. */
export const projectKey = (cwd: string | null): string => {
  const path = (cwd ?? "").replace(/\\/g, "/").replace(/^\/\/\?\/UNC\//i, "//").replace(/^\/\/\?\//, "");
  const root = /^([A-Za-z]:)?\/+$/.exec(path);
  return root ? `${root[1] ?? ""}/` : path.replace(/\/+$/, "");
};

/** What `list_projects` returns, worked out from sessions already in hand. */
export function projectsOf(sessions: SessionSummary[]): ProjectSummary[] {
  const byCwd = new Map<string, ProjectSummary>();
  for (const s of sessions) {
    const cwd = projectKey(s.cwd);
    let project = byCwd.get(cwd);
    if (!project) {
      const cut = cwd.lastIndexOf("/");
      const name = cwd.slice(cut + 1);
      project = {
        cwd,
        name: name || cwd,
        parent_hint: name && cut >= 0 ? (/^[a-z]:\//i.test(cwd) && cut === 2 ? cwd.slice(0, 3) : cwd.slice(0, cut) || "/") : null,
        session_count: 0,
        error_session_count: 0,
        latest_started_at_ms: 0,
      };
      byCwd.set(cwd, project);
    }
    project.session_count++;
    if (s.error_count > 0) project.error_session_count++;
    project.latest_started_at_ms = Math.max(project.latest_started_at_ms, s.started_at_ms);
  }
  return [...byCwd.values()].sort((a, b) => b.latest_started_at_ms - a.latest_started_at_ms || (a.cwd < b.cwd ? -1 : 1));
}
