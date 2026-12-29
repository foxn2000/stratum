import { useMemo } from "react";
import type { LineageGraph } from "../api";
import { HarnessMark } from "../components/HarnessMark";
import { useMessages } from "../lib/i18n";
import { endMs, type LineageRow, lineageRows, timeTicks } from "../lib/lineage";

interface Props {
  graph: LineageGraph;
  activeId: string;
  onOpen: (id: string) => void;
}

export function LineageView({ graph, activeId, onOpen }: Props) {
  const t = useMessages();
  const rows = useMemo(() => lineageRows(graph), [graph]);
  const now = useMemo(() => Date.now(), [graph]);

  if (rows.length <= 1)
    return (
      <div className="empty page">
        <p>{t.noLineage}</p>
      </div>
    );

  const start = Math.min(...rows.map((r) => r.session.started_at_ms));
  const span = Math.max(1000, ...rows.map((r) => endMs(r.session, now) - start));
  const x = (ms: number) => `${(((ms - start) / span) * 100).toFixed(3)}%`;
  const ticks = timeTicks(span);

  return (
    <div className="scroll lineage" role="tree" aria-label={t.view.lineage}>
      <div className="lineage-axis">
        <span />
        <div className="track num">
          {ticks.map((ms) => (
            <span key={ms} style={{ left: `${(ms / span) * 100}%` }}>
              {ms === 0 ? "0" : t.duration(ms).replace(/ ?00(s|秒|m|分)$/, "").replace(/\.0(s|秒)$/, "$1")}
            </span>
          ))}
        </div>
        <span />
      </div>
      {rows.map((row) => {
        const { session: s, edge } = row;
        // Clock skew between logs can put the end before the start.
        const elapsedMs = Math.max(0, endMs(s, now) - s.started_at_ms);
        return (
          <button
            key={s.id}
            className="lineage-row"
            role="treeitem"
            aria-level={row.depth + 1}
            aria-current={s.id === activeId || undefined}
            onClick={() => onOpen(s.id)}
          >
            <span className="lineage-name">
              <Guides row={row} />
              <HarnessMark harness={s.harness} />
              <span className="lineage-text">
                <span className="truncate">{s.title}</span>
                <span className="facts">
                  <span>{t.harness(s.harness)}</span>
                  {edge && edge.confidence < 1 && <span className="warn num">{t.match(edge.confidence)}</span>}
                  {edge && (
                    <span className="truncate" title={t.relation[edge.relation]}>
                      {t.relation[edge.relation]}
                    </span>
                  )}
                </span>
              </span>
            </span>
            <span className="track">
              {ticks.map((ms) => (
                <i key={ms} className="grid" style={{ left: `${(ms / span) * 100}%` }} />
              ))}
              <span
                className="bar"
                data-status={s.status}
                data-inferred={(edge && edge.confidence < 1) || undefined}
                style={{ left: x(s.started_at_ms), width: `max(3px, ${((elapsedMs / span) * 100).toFixed(3)}%)` }}
              />
            </span>
            <span className="time num">{t.duration(elapsedMs)}</span>
          </button>
        );
      })}
    </div>
  );
}

/** Each child's mark sits one step right of its parent's; connectors run through mark centres. */
const INDENT = 24;

function Guides({ row }: { row: LineageRow }) {
  if (row.depth === 0) return null;
  const width = row.depth * INDENT;
  const elbow = width - INDENT + 8;
  return (
    <svg className="guides" width={width} height="52" aria-hidden="true">
      {row.guides.map((on, i) => on && <path key={i} d={`M${i * INDENT + 8.5} 0V52`} />)}
      <path d={`M${elbow + 0.5} 0V${row.isLast ? 26.5 : 52}M${elbow + 0.5} 26.5H${width - 4}`} />
    </svg>
  );
}
