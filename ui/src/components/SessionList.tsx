import { useVirtualizer } from "@tanstack/react-virtual";
import { type RefObject, useEffect, useMemo, useRef } from "react";
import type { ProjectSummary, SessionListResponse, SessionSort, SessionSummary } from "../api";
import { dayGroup, folderName, fullTime, homePath } from "../lib/format";
import type { Async } from "../lib/hooks";
import { type Messages, useMessages } from "../lib/i18n";
import type { Navigate, Route } from "../lib/route";
import { HarnessMark } from "./HarnessMark";
import { Icon } from "./Icon";
import { ProjectList } from "./ProjectList";

const SORTS: SessionSort[] = ["started_at_ms", "duration_ms", "step_count", "error_count", "title"];
const HEADING_HEIGHT = 32;
const SESSION_HEIGHT = 68;

type Row = { type: "heading"; label: string; dataset: string | null } | { type: "session"; session: SessionSummary };

interface Props {
  list: Async<SessionListResponse>;
  projects: ProjectSummary[];
  route: Route;
  navigate: Navigate;
  query: string;
  onQuery: (q: string) => void;
  searchRef: RefObject<HTMLInputElement | null>;
  /** The row to highlight: the open session, or its root when children are hidden. */
  activeId: string | null;
  onOpen: (id: string) => void;
  hasMore: boolean;
  onReachEnd: () => void;
}

export function SessionList({ list, projects, route, navigate, query, onQuery, searchRef, activeId, onOpen, hasMore, onReachEnd }: Props) {
  const t = useMessages();
  const scroller = useRef<HTMLDivElement>(null);
  const sessions = list.data?.sessions;
  const rows = useMemo(() => toRows(sessions ?? [], route, t), [sessions, route.sort, route.source, route.dataset, t]);
  const virtual = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scroller.current,
    estimateSize: (i) => (rows[i]?.type === "heading" ? HEADING_HEIGHT : SESSION_HEIGHT),
    overscan: 8,
    getItemKey: (i) => {
      const row = rows[i]!;
      return row.type === "heading" ? `h:${row.label}` : row.session.id;
    },
  });

  const activeRow = rows.findIndex((r) => r.type === "session" && r.session.id === activeId);
  useEffect(() => {
    if (activeRow >= 0) virtual.scrollToIndex(activeRow, { align: "auto" });
  }, [activeId, activeRow >= 0]);

  const items = virtual.getVirtualItems();
  const last = items.at(-1)?.index ?? 0;
  useEffect(() => {
    if (hasMore && !list.loading && last >= rows.length - 20) onReachEnd();
  }, [hasMore, list.loading, last, rows.length, onReachEnd]);

  return (
    <section className="list" aria-label={t.list.title}>
      <div className="list-head">
        <label className="search">
          <Icon name="search" size={14} />
          <input
            ref={searchRef}
            value={query}
            onChange={(e) => onQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                onQuery("");
                e.currentTarget.blur();
              }
            }}
            placeholder={t.list.search}
            aria-label={t.list.search}
            spellCheck={false}
          />
          <kbd>/</kbd>
        </label>
        {/* Imported datasets run in throwaway directories, which say nothing about them. */}
        {(route.project != null || (route.source !== "hf_dataset" && projects.length > 0)) && (
          <ProjectList projects={projects} selected={route.project} onSelect={(project) => navigate({ project }, true)} />
        )}
        {route.model && (
          <div className="list-tools">
            <button className="toggle truncate" aria-label={t.list.clearModel(route.model)} onClick={() => navigate({ model: null }, true)}>
              {route.model} ×
            </button>
          </div>
        )}
        <div className="list-tools">
          <span className="select">
            <select aria-label={t.list.sortBy} value={route.sort} onChange={(e) => navigate({ sort: e.target.value as SessionSort }, true)}>
              {SORTS.map((value) => (
                <option key={value} value={value}>
                  {t.list.sort[value]}
                </option>
              ))}
            </select>
            <Icon name="chevron" size={10} />
          </span>
          <span className="grow" />
          <button className="toggle" aria-pressed={route.errors} onClick={() => navigate({ errors: !route.errors }, true)}>
            {t.list.errors}
          </button>
          <button
            className="toggle"
            aria-pressed={route.children}
            title={t.list.subagentsHint}
            onClick={() => navigate({ children: !route.children }, true)}
          >
            {t.list.subagents}
          </button>
        </div>
      </div>

      <div className="scroll" ref={scroller}>
        {list.error ? (
          <div className="empty">
            <p>{t.list.loadFailed(list.error)}</p>
            <button className="button" onClick={list.reload}>
              {t.tryAgain}
            </button>
          </div>
        ) : list.data && rows.length === 0 ? (
          <div className="empty">
            <p>{emptyText(route, query, t)}</p>
          </div>
        ) : (
          <div className="virtual" style={{ height: virtual.getTotalSize() }}>
            {items.map((item) => {
              const row = rows[item.index]!;
              const style = { height: item.size, transform: `translateY(${item.start}px)` };
              if (row.type === "session")
                return (
                  <SessionRow
                    key={item.key}
                    session={row.session}
                    active={row.session.id === activeId}
                    showProject={route.project == null && route.source !== "hf_dataset"}
                    style={style}
                    onOpen={onOpen}
                  />
                );
              return (
                <div key={item.key} className="list-heading" style={style}>
                  <span className="truncate">{row.label}</span>
                  {row.dataset && (
                    <button className="link" onClick={() => navigate({ dataset: route.dataset ? null : row.dataset, view: "cohort" })}>
                      {route.dataset ? t.list.allDatasets : t.list.analyze}
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>
    </section>
  );
}

function SessionRow({
  session: s,
  active,
  showProject,
  style,
  onOpen,
}: {
  session: SessionSummary;
  active: boolean;
  /** Off while the list holds a single project. */
  showProject: boolean;
  style: React.CSSProperties;
  onOpen: (id: string) => void;
}) {
  const t = useMessages();
  return (
    <button className="session" style={style} aria-current={active || undefined} onClick={() => onOpen(s.id)} title={s.title}>
      <HarnessMark harness={s.harness} size={18} />
      <span className="session-title truncate">{s.title}</span>
      <span className="session-meta">
        {showProject && s.cwd && (
          <span className="session-project" title={homePath(s.cwd)}>
            <Icon name="folder" size={12} />
            <span className="truncate">{folderName(s.cwd)}</span>
          </span>
        )}
        <span className="truncate">{s.model ?? t.harness(s.harness)}</span>
      </span>
      <span className="session-flag num">
        {s.status === "running" ? (
          <span className="live">{t.live}</span>
        ) : s.status === "failed" ? (
          <span className="danger">{t.status.failed}</span>
        ) : s.subagent_count > 0 ? (
          <span title={t.list.started(s.subagent_count)}>
            <Icon name="branch" size={13} />
            {s.subagent_count}
          </span>
        ) : s.parent_session_id ? (
          <span title={t.list.startedByAgent}>
            <Icon name="branch" size={13} />
          </span>
        ) : null}
      </span>
      <span className="session-meta session-numbers num">
        <span>{t.steps(s.step_count)}</span>
        <span>{t.duration(s.duration_ms)}</span>
        <span title={fullTime(s.started_at_ms)}>{t.relativeTime(s.started_at_ms)}</span>
      </span>
    </button>
  );
}

function toRows(sessions: SessionSummary[], route: Route, t: Messages): Row[] {
  const byDataset = route.source === "hf_dataset";
  if (!byDataset && route.sort !== "started_at_ms") return sessions.map((session) => ({ type: "session", session }));
  const groups = new Map<string, SessionSummary[]>();
  for (const s of sessions) {
    const label = byDataset ? (s.dataset_name ?? t.list.unnamedDataset) : t.day[dayGroup(s.started_at_ms)];
    const group = groups.get(label);
    if (group) group.push(s);
    else groups.set(label, [s]);
  }
  return [...groups].flatMap(([label, group]): Row[] => [
    { type: "heading", label, dataset: byDataset ? group[0]!.dataset_name : null },
    ...group.map((session) => ({ type: "session" as const, session })),
  ]);
}

function emptyText(route: Route, query: string, t: Messages): string {
  if (query) return t.list.noMatch(query);
  if (route.source === "live") return t.list.noneRunning;
  if (route.source === "hf_dataset") return t.list.noDatasets;
  if (route.errors) return t.list.noErrors;
  return t.list.none;
}
