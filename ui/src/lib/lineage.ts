import type { LineageEdge, LineageGraph, SessionSummary } from "../api";

export interface LineageRow {
  session: SessionSummary;
  edge: LineageEdge | null;
  depth: number;
  /** For each ancestor level, whether its connector continues below this row. */
  guides: boolean[];
  isLast: boolean;
}

export interface LineageLink {
  parent: SessionSummary;
  child: SessionSummary;
  /** Null when only the child's own `parent_session_id` records the link. */
  edge: LineageEdge | null;
}

/** Every link between indexed sessions: explicit edges, then native parents that no edge covers. */
function lineageLinks(graph: LineageGraph): LineageLink[] {
  const byId = new Map(graph.sessions.map((s) => [s.id, s]));
  const links: LineageLink[] = [];
  const add = (parentId: string | null, childId: string, edge: LineageEdge | null) => {
    const parent = parentId != null && byId.get(parentId);
    const child = byId.get(childId);
    if (parent && child && parent !== child) links.push({ parent, child, edge });
  };
  for (const edge of graph.edges) add(edge.parent_session_id, edge.child_session_id, edge);
  for (const s of graph.sessions)
    if (!graph.edges.some((e) => e.child_session_id === s.id && e.parent_session_id === s.parent_session_id)) add(s.parent_session_id, s.id, null);
  return links;
}

/** The parent the session itself records, else the first one linked by an edge. */
const pickParent = (links: LineageLink[], id: string): LineageLink | undefined => {
  const parents = links.filter((l) => l.child.id === id);
  return parents.find((l) => l.parent.id === l.child.parent_session_id) ?? parents[0];
};

export const parentLink = (graph: LineageGraph, id: string) => pickParent(lineageLinks(graph), id);

/** Direct children in start order. */
export const childLinks = (graph: LineageGraph, id: string) =>
  lineageLinks(graph)
    .filter((l) => l.parent.id === id)
    .sort((a, b) => a.child.started_at_ms - b.child.started_at_ms);

/** Depth-first rows, siblings in start order. Tolerates missing sessions and cycles in heuristic links. */
export function lineageRows(graph: LineageGraph): LineageRow[] {
  const children = new Map<string, LineageLink[]>();
  for (const link of lineageLinks(graph)) {
    const list = children.get(link.parent.id);
    if (list) list.push(link);
    else children.set(link.parent.id, [link]);
  }
  for (const list of children.values()) list.sort((a, b) => a.child.started_at_ms - b.child.started_at_ms);

  const rows: LineageRow[] = [];
  const seen = new Set<string>();
  const visit = (session: SessionSummary, edge: LineageEdge | null, depth: number, guides: boolean[], isLast: boolean) => {
    if (seen.has(session.id)) return;
    seen.add(session.id);
    rows.push({ session, edge, depth, guides, isLast });
    const next = children.get(session.id) ?? [];
    next.forEach((l, i) => visit(l.child, l.edge, depth + 1, depth === 0 ? [] : [...guides, !isLast], i === next.length - 1));
  };
  const root = graph.sessions.find((s) => s.id === graph.root_session_id);
  if (root) visit(root, null, 0, [], true);
  return rows;
}

/** Sessions from the root down to `id`, inclusive. */
export function ancestry(graph: LineageGraph, id: string): SessionSummary[] {
  const links = lineageLinks(graph);
  const path: SessionSummary[] = [];
  let at = graph.sessions.find((s) => s.id === id);
  while (at && !path.includes(at)) {
    path.unshift(at);
    at = pickParent(links, at.id)?.parent;
  }
  return path;
}

export const endMs = (s: SessionSummary, now: number) =>
  s.ended_at_ms ?? (s.duration_ms != null ? s.started_at_ms + s.duration_ms : s.status === "running" ? now : s.started_at_ms);

/** 4–6 round tick offsets covering `span` milliseconds. */
export function timeTicks(span: number): number[] {
  const units = [1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 14400, 28800, 86400].map((s) => s * 1000);
  const step = units.find((u) => span / u <= 6) ?? Math.ceil(span / 6);
  const ticks: number[] = [];
  for (let t = 0; t <= span; t += step) ticks.push(t);
  return ticks;
}
