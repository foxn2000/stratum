import { useMemo } from "react";
import type { ProjectSummary } from "../api";
import { folderName, homePath } from "../lib/format";
import { useStored } from "../lib/hooks";
import { useMessages } from "../lib/i18n";
import { Icon } from "./Icon";

interface Props {
  projects: ProjectSummary[];
  /** The chosen project's directory, or null for all of them. */
  selected: string | null;
  onSelect: (project: string | null) => void;
}

/** Folded, it still shows the chosen project, so an active filter is never hidden. */
export function ProjectList({ projects, selected, onSelect }: Props) {
  const t = useMessages();
  const [open, setOpen] = useStored<boolean>("stratum.projects", true);
  const hints = useMemo(() => parentHints(projects), [projects]);
  const total = projects.reduce((sum, p) => sum + p.session_count, 0);
  // The other filters can leave the chosen project without matches; it stays listed so it can be cleared.
  const chosen = projects.find((p) => p.cwd === selected);
  const missing = selected != null && !chosen;

  const row = (cwd: string, name: string, count: number, hint?: string) => {
    const on = cwd === selected;
    return (
      <button
        key={cwd}
        className="project"
        aria-pressed={on}
        title={on ? t.projects.clear : homePath(cwd) || undefined}
        onClick={() => onSelect(on ? null : cwd)}
      >
        <Icon name="folder" size={14} />
        <span className="project-name">
          <span className="truncate">{name || t.projects.noFolder}</span>
          {hint && <span className="truncate muted">{hint}</span>}
        </span>
        <span className="num">{count.toLocaleString("en-US")}</span>
        {on && <Icon name="close" size={12} />}
      </button>
    );
  };

  return (
    <section className="projects" aria-label={t.projects.title}>
      <button className="projects-head" aria-expanded={open} onClick={() => setOpen(!open)}>
        <Icon name="chevron" size={12} />
        <h3>{t.projects.title}</h3>
      </button>
      {(open || selected != null) && (
        <div className="projects-list">
          {open && (
            <button className="project" aria-pressed={selected == null} onClick={() => onSelect(null)}>
              <Icon name="all" size={14} />
              <span className="project-name">{t.projects.all}</span>
              <span className="num">{total.toLocaleString("en-US")}</span>
            </button>
          )}
          {missing && row(selected, folderName(selected), 0)}
          {(open ? projects : chosen ? [chosen] : []).map((p) => row(p.cwd, p.name, p.session_count, hints.get(p.cwd)))}
        </div>
      )}
    </section>
  );
}

/** For folders that share a name, the shortest end of the parent path that tells them apart. */
export function parentHints(projects: ProjectSummary[]): Map<string, string> {
  const byName = new Map<string, ProjectSummary[]>();
  for (const p of projects) byName.set(p.name, [...(byName.get(p.name) ?? []), p]);
  const hints = new Map<string, string>();
  for (const same of byName.values()) {
    if (same.length < 2) continue;
    const parents = same.map((p) => homePath(p.parent_hint ?? "").split("/"));
    const depth = Math.max(...parents.map((p) => p.length));
    const tails = (n: number) => parents.map((p) => p.slice(-n).join("/"));
    let n = 1;
    while (n < depth && new Set(tails(n)).size < same.length) n++;
    tails(n).forEach((tail, i) => tail && hints.set(same[i]!.cwd, tail));
  }
  return hints;
}
