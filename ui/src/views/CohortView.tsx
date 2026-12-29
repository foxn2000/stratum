import { useState } from "react";
import type { CohortAnalytics, SessionSummary } from "../api";
import { type BarAction, Bars, Histogram, niceMax } from "../components/Charts";
import { HarnessMark } from "../components/HarnessMark";
import { Icon } from "../components/Icon";
import { compact, humanize, percent } from "../lib/format";
import type { Async } from "../lib/hooks";
import { type Messages, useMessages } from "../lib/i18n";

/** The parts of the list filter that a chart row can set. */
export interface CohortFilter {
  query: string;
  model: string | null;
  errors: boolean;
}

interface Props {
  cohort: Async<CohortAnalytics>;
  known: ReadonlyMap<string, SessionSummary>;
  filter: CohortFilter;
  onFilter: (change: Partial<CohortFilter>) => void;
  onOpen: (id: string) => void;
}

/** Only these warnings imply a failed call, which is what the list can filter by. */
const FAILURE = /loop|fail|error|retry/;

export function CohortView({ cohort, known, filter, onFilter, onOpen }: Props) {
  const t = useMessages();
  const byModel = (model: string): BarAction => {
    const pressed = filter.model === model;
    return { title: t.cohort.filterModel(model), pressed, run: () => onFilter({ model: pressed ? null : model }) };
  };
  const byTool = (tool: string): BarAction => {
    const pressed = filter.errors && filter.query === tool;
    return {
      title: t.cohort.searchTool(tool),
      pressed,
      run: () => onFilter(pressed ? { query: "", errors: false } : { query: tool, errors: true }),
    };
  };
  const byWarning = (kind: string): BarAction | null =>
    FAILURE.test(kind) ? { title: t.cohort.listErrors, pressed: filter.errors, run: () => onFilter({ errors: !filter.errors }) } : null;
  const c = cohort.data;
  if (cohort.error)
    return (
      <div className="empty page">
        <p>{t.cohort.failed(cohort.error)}</p>
        <button className="button" onClick={cohort.reload}>
          {t.tryAgain}
        </button>
      </div>
    );
  if (!c) return <div className="page" aria-busy="true" />;
  if (c.session_count === 0)
    return (
      <div className="empty page">
        <p>{t.cohort.empty}</p>
      </div>
    );
  return (
    <div className="scroll cohort">
      <p className="lede num">{t.cohort.summary(c.session_count, c.pass_rate)}</p>
      {c.token_counts.length < c.session_count && (
        <p className="muted">{t.cohort.sampled(c.token_counts.length)}</p>
      )}
      <div className="cohort-grid">
        <Histogram title={t.cohort.reasoningShare} values={c.reasoning_ratios} max={1} format={percent} />
        <Histogram title={t.cohort.tokens} values={c.token_counts} max={niceMax(c.token_counts)} format={compact} />
        {c.rewards.length > 0 && <Histogram title={t.cohort.reward} values={c.rewards} max={Math.max(1, ...c.rewards)} format={(v) => v.toFixed(2)} />}
        <Bars title={t.cohort.phases} counts={c.phase_counts} label={(phase) => t.phase[phase as keyof Messages["phase"]] ?? humanize(phase)} share />
        <Bars title={t.cohort.failedCalls} counts={c.tool_errors} action={byTool} />
        <Bars title={t.cohort.models} counts={c.model_counts} action={byModel} />
        <Bars title={t.cohort.warnings} counts={c.anomaly_counts} label={t.anomalyKind} action={byWarning} />
      </div>
      {c.clusters.length > 0 && (
        <section className="clusters">
          <h3>{t.cohort.similarTasks}</h3>
          {c.clusters.map((cluster) => (
            <Cluster key={cluster.label} {...cluster} known={known} onOpen={onOpen} />
          ))}
        </section>
      )}
    </div>
  );
}

const CLUSTER_CAP = 8;

function Cluster({ label, session_ids, known, onOpen }: CohortAnalytics["clusters"][number] & Pick<Props, "known" | "onOpen">) {
  const t = useMessages();
  const [open, setOpen] = useState(false);
  const [all, setAll] = useState(false);
  const ids = all ? session_ids : session_ids.slice(0, CLUSTER_CAP);
  return (
    <div>
      <button className="row-link" aria-expanded={open} onClick={() => setOpen(!open)}>
        <Icon name="chevron" size={12} />
        <span className="grow truncate">{label}</span>
        <span className="num muted">{session_ids.length}</span>
      </button>
      {open && (
        <div className="cluster-members">
          {ids.map((id) => {
            const s = known.get(id);
            return (
              <button key={id} className="row-link" onClick={() => onOpen(id)}>
                {s && <HarnessMark harness={s.harness} size={14} />}
                <span className="grow truncate">{s ? s.title : id}</span>
                {s && <span className="muted">{s.model}</span>}
                {s?.resolved != null && <span className={s.resolved ? "muted" : "danger"}>{s.resolved ? t.passed : t.status.failed}</span>}
              </button>
            );
          })}
          {ids.length < session_ids.length && (
            <button className="link" onClick={() => setAll(true)}>
              {t.showMore(session_ids.length - ids.length)}
            </button>
          )}
        </div>
      )}
    </div>
  );
}
