import { useMemo, useState } from "react";
import type { LineageEdge, SessionSummary } from "../api";
import { useApi } from "../lib/api-context";
import { buildTrajectory, isError, type Step } from "../lib/episodes";
import { shortId } from "../lib/format";
import { useAsync } from "../lib/hooks";
import { useMessages } from "../lib/i18n";
import { actionParts } from "./ActionRow";
import { HarnessMark } from "./HarnessMark";
import { RichText } from "./RichText";

const PEEK_STEPS = 6;

interface Props {
  link: LineageEdge;
  child: SessionSummary | undefined;
  onOpen: (id: string) => void;
}

/** The point where one agent's trajectory enters another's. */
export function PortalCard({ link, child, onOpen }: Props) {
  const t = useMessages();
  const [open, setOpen] = useState(false);
  if (!child) return <p className="note">{t.trace.notIndexed}</p>;
  return (
    <div className="portal">
      <div className="portal-head">
        <HarnessMark harness={child.harness} size={20} />
        <div className="portal-title">
          <strong className="truncate">{child.title}</strong>
          <span className="facts num">
            <span>{t.harness(child.harness)}</span>
            <span>{t.steps(child.step_count)}</span>
            <span>{t.duration(child.duration_ms)}</span>
            {child.status !== "completed" && child.status !== "unknown" && (
              <span className={child.status === "failed" ? "danger" : child.status === "running" ? "live" : undefined}>
                {t.status[child.status]}
              </span>
            )}
            {link.confidence < 1 && (
              <span className="warn" title={link.evidence_reason}>
                {t.match(link.confidence)}
              </span>
            )}
            <span className="truncate">{child.model}</span>
          </span>
        </div>
        <button className="button" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? t.trace.hideSteps : t.trace.inspectInline}
        </button>
        <button className="button" onClick={() => onOpen(child.id)}>
          {t.openTrajectory}
        </button>
      </div>
      {open && <Peek id={child.id} />}
    </div>
  );
}

function Peek({ id }: { id: string }) {
  const api = useApi();
  const t = useMessages();
  const { data, error } = useAsync(() => api.getSessionDetail(id), id);
  const [all, setAll] = useState(false);
  const steps = useMemo(() => data && buildTrajectory(data).steps.filter((s) => s.type !== "prompt"), [data]);
  if (error) return <p className="note">{t.trace.peekFailed(error)}</p>;
  if (!steps) return <div className="peek" aria-busy="true" />;
  const shown = all ? steps : steps.slice(0, PEEK_STEPS);
  return (
    <div className="peek">
      {shown.map((s) => (
        <PeekStep key={s.index} step={s} />
      ))}
      {shown.length < steps.length && (
        <button className="link" onClick={() => setAll(true)}>
          {t.trace.moreSteps(steps.length - shown.length)}
        </button>
      )}
    </div>
  );
}

function PeekStep({ step }: { step: Step }) {
  const t = useMessages();
  if (step.type === "action") {
    const { verb, target } = actionParts(step, t);
    return (
      <div className="peek-action">
        <span className="verb">{verb}</span>
        <code className="truncate">{target}</code>
        {isError(step) && <span className="danger">{t.failed}</span>}
        <span className="time num">{t.duration(step.durationMs)}</span>
      </div>
    );
  }
  const text = step.event.kind === "system_or_state" ? step.event.detail : step.event.content;
  return (
    <div className="peek-text">
      <RichText text={text} />
    </div>
  );
}

/** `link` is null when the log names the parent without saying where or how the child started. */
export function LinkEvidence({ link, child }: { link: LineageEdge | null; child: SessionSummary | undefined }) {
  const t = useMessages();
  return (
    <dl className="facts-table">
      <dt>{t.inspector.trajectory}</dt>
      <dd>{child ? `${t.harness(child.harness)} ${shortId(child.native_id)}` : link?.child_session_id}</dd>
      {link && (
        <>
          <dt>{t.inspector.relation}</dt>
          <dd>{t.relation[link.relation]}</dd>
          <dt>{t.inspector.match}</dt>
          <dd className="num">{link.confidence >= 1 ? t.inspector.exact : t.inspector.inferred(link.confidence)}</dd>
          <dt>{t.inspector.evidence}</dt>
          <dd>{link.evidence_reason}</dd>
        </>
      )}
    </dl>
  );
}
