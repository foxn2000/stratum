import { memo, useState } from "react";
import type { Anomaly, SessionSummary } from "../api";
import { type ActionStep, type Block, groupActions, type ReasoningStep, type TextStep } from "../lib/episodes";
import { elapsed } from "../lib/format";
import { useMessages } from "../lib/i18n";
import { ActionRow } from "./ActionRow";
import { Icon } from "./Icon";
import { PortalCard } from "./PortalCard";
import { RichText } from "./RichText";

/** Longer reasoning is clamped until opened, so one block cannot push its actions off screen. */
const CLAMP_CHARS = 1400;

export interface BlockProps {
  block: Block;
  startMs: number;
  /** Only passed to the block that contains it, so moving the selection renders two blocks. */
  selected: number | null;
  expanded: ReadonlySet<number>;
  openGroups: ReadonlySet<number>;
  sessions: ReadonlyMap<string, SessionSummary>;
  anomalies: ReadonlyMap<number, Anomaly[]>;
  onSelect: (index: number) => void;
  onToggle: (index: number) => void;
  onToggleGroup: (index: number) => void;
  onOpenSession: (id: string) => void;
}

export const BlockView = memo(function BlockView(p: BlockProps) {
  return p.block.type === "message" ? <Message step={p.block.step} {...p} /> : <Episode {...p} block={p.block} />;
});

function Episode({ block, ...p }: BlockProps & { block: Extract<Block, { type: "episode" }> }) {
  const lead = block.reasoning[0] ?? block.actions[0];
  return (
    <article className="block episode">
      {block.reasoning.map((step) => (
        <Reasoning key={step.index} step={step} startMs={p.startMs} selected={p.selected === step.index} onSelect={p.onSelect} />
      ))}
      {block.reasoning.length === 0 && <Gutter ms={lead?.startMs ?? null} startMs={p.startMs} />}
      {block.actions.length > 0 && (
        <div className="actions">
          {groupActions(block.actions).map((run) =>
            run.type === "one" ? (
              <Action key={run.step.index} step={run.step} {...p} />
            ) : (
              <ActionGroup key={run.steps[0]!.index} steps={run.steps} {...p} />
            ),
          )}
        </div>
      )}
    </article>
  );
}

type RowProps = Omit<BlockProps, "block">;

function Action({ step, ...p }: RowProps & { step: ActionStep }) {
  const t = useMessages();
  return (
    <>
      {p.anomalies.get(step.index)?.map((a) => (
        <p key={a.kind} className="anomaly" title={a.description}>
          <Icon name="warning" size={14} />
          <span className="truncate">{t.anomaly(a)}</span>
        </p>
      ))}
      <ActionRow step={step} selected={p.selected === step.index} expanded={p.expanded.has(step.index)} onSelect={p.onSelect} onToggle={p.onToggle} />
      {step.links.map((link) => (
        <PortalCard key={link.child_session_id} link={link} child={p.sessions.get(link.child_session_id)} onOpen={p.onOpenSession} />
      ))}
    </>
  );
}

function ActionGroup({ steps, ...p }: RowProps & { steps: ActionStep[] }) {
  const t = useMessages();
  const first = steps[0]!.index;
  const open = p.openGroups.has(first);
  const reads = steps.filter((s) => s.call?.category === "file_read").length;
  return (
    <>
      <div className="action" data-step={open ? undefined : first}>
        <div className="action-line" data-selected={(!open && p.selected === first) || undefined}>
          <button className="group-toggle" aria-expanded={open} onClick={() => p.onToggleGroup(first)}>
            <Icon name="chevron" size={12} />
            <Icon name="search" size={14} />
            <span>{t.trace.explored(reads, steps.length - reads)}</span>
            <span className="time num">{t.duration(steps.reduce((sum, s) => sum + (s.durationMs ?? 0), 0))}</span>
          </button>
        </div>
      </div>
      {open && (
        <div className="group-steps">
          {steps.map((step) => (
            <Action key={step.index} step={step} {...p} />
          ))}
        </div>
      )}
    </>
  );
}

function Reasoning({ step, startMs, selected, onSelect }: { step: ReasoningStep; startMs: number; selected: boolean; onSelect: (i: number) => void }) {
  const t = useMessages();
  const [open, setOpen] = useState(false);
  const { content, summary, token_count } = step.event;
  const text = content.trim() || summary?.trim() || "";
  const long = text.length > CLAMP_CHARS;
  return (
    <div className="reasoning" data-step={step.index} data-selected={selected || undefined}>
      <Gutter
        label={step.phase ? t.phase[step.phase] : t.trace.reasoning}
        tone={step.phase === "backtrack" ? "warn" : undefined}
        ms={step.startMs}
        startMs={startMs}
      />
      {/* Not a button: the text must stay selectable. The keyboard path is j / k. */}
      <div className="prose" onClick={() => getSelection()?.isCollapsed !== false && onSelect(step.index)}>
        <div data-clamped={(long && !open) || undefined}>
          {text ? <RichText text={text} /> : <p className="muted">{t.trace.noText}</p>}
        </div>
        {long && (
          <button
            className="link"
            onClick={(e) => {
              e.stopPropagation();
              setOpen(!open);
            }}
          >
            {open ? t.trace.showLess : t.trace.showAll}
          </button>
        )}
      </div>
      <div className="cost num">
        <span>{t.duration(step.durationMs)}</span>
        {token_count != null && <span>{t.tokensShort(token_count)}</span>}
      </div>
    </div>
  );
}

function Message({ step, startMs, selected, onSelect }: { step: TextStep } & Pick<BlockProps, "startMs" | "selected" | "onSelect">) {
  const t = useMessages();
  const e = step.event;
  return (
    <article className="block message" data-kind={step.type} data-step={step.index} data-selected={selected === step.index || undefined}>
      <Gutter label={e.kind === "system_or_state" ? e.label : step.type === "prompt" ? t.trace.prompt : t.trace.answer} ms={step.startMs} startMs={startMs} />
      <div className="prose" onClick={() => getSelection()?.isCollapsed !== false && onSelect(step.index)}>
        <RichText text={e.kind === "system_or_state" ? e.detail : e.content} />
      </div>
    </article>
  );
}

function Gutter({ label, tone, ms, startMs }: { label?: string; tone?: "warn"; ms: number | null; startMs: number }) {
  return (
    <div className="gutter">
      {label && <span className={tone}>{label}</span>}
      {ms != null && <time className="num">{elapsed(ms - startMs)}</time>}
    </div>
  );
}
