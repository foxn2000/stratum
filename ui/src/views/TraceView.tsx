import { useVirtualizer } from "@tanstack/react-virtual";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { Anomaly, SessionDetail } from "../api";
import { BlockView } from "../components/Episode";
import { Icon } from "../components/Icon";
import { Scrubber } from "../components/Scrubber";
import {
  type ActionStep,
  type Block,
  blockIndexes,
  filterBlocks,
  groupActions,
  isError,
  navigableSteps,
  type StepFilter,
  type Trajectory,
} from "../lib/episodes";
import { useHotkeys } from "../lib/hooks";
import { useMessages } from "../lib/i18n";

const FILTERS: StepFilter[] = ["all", "reasoning", "edits", "shell", "subagents", "errors"];

interface Props {
  detail: SessionDetail;
  trajectory: Trajectory;
  selected: number | null;
  show: StepFilter;
  hotkeys: boolean;
  onSelect: (index: number, inspect: boolean) => void;
  onShow: (filter: StepFilter) => void;
  onOpenSession: (id: string) => void;
}

export function TraceView({ detail, trajectory, selected, show, hotkeys, onSelect, onShow, onOpenSession }: Props) {
  const t = useMessages();
  const { steps, blocks: allBlocks, stepByEvent, startMs } = trajectory;
  const running = detail.summary.status === "running";
  const [expanded, toggleExpanded] = useToggleSet();
  const [openGroups, toggleGroup] = useToggleSet();
  const scroller = useRef<HTMLDivElement>(null);
  // Live sessions stay pinned to the newest step until the user scrolls or jumps away.
  const [pinned, setPinned] = useState(running && selected == null);

  const available = useMemo(() => FILTERS.filter((f) => f === "all" || filterBlocks(allBlocks, f).length > 0), [allBlocks]);
  const filter = available.includes(show) ? show : "all";
  const blocks = useMemo(() => filterBlocks(allBlocks, filter), [allBlocks, filter]);
  const blockOf = useMemo(() => new Map(blocks.flatMap((b, i) => blockIndexes(b).map((index) => [index, i] as const))), [blocks]);
  const nav = useMemo(() => navigableSteps(blocks, openGroups), [blocks, openGroups]);
  const childSessions = useMemo(() => new Map(detail.lineage.sessions.map((s) => [s.id, s])), [detail]);
  const anomalies = useMemo(() => {
    const map = new Map<number, Anomaly[]>();
    for (const a of detail.insights.anomalies) {
      const index = stepByEvent.get(a.event_index)?.index ?? a.event_index;
      map.set(index, [...(map.get(index) ?? []), a]);
    }
    return map;
  }, [detail, stepByEvent]);

  const virtual = useVirtualizer({
    count: blocks.length,
    getScrollElement: () => scroller.current,
    estimateSize: () => 150,
    overscan: 4,
    paddingStart: 12,
    paddingEnd: 48,
    getItemKey: (i) => blockIndexes(blocks[i]!)[0]!,
  });

  const reveal = useCallback(
    (index: number, center: boolean) => {
      const find = () => scroller.current?.querySelector(`[data-step="${index}"]`);
      const block = blockOf.get(index);
      if (block === undefined) return;
      const row = find();
      if (row && !center) return row.scrollIntoView({ block: "nearest" });
      virtual.scrollToIndex(block, { align: "center" });
      // A block can be taller than the viewport, so bring the step itself into view once it is mounted.
      requestAnimationFrame(() => requestAnimationFrame(() => find()?.scrollIntoView({ block: "center" })));
    },
    [blockOf, virtual],
  );

  // A step chosen from search, the timeline, the URL or error navigation may be filtered out or inside a folded run.
  const pending = useRef<number | null>(null);
  const jump = useCallback(
    (index: number) => {
      pending.current = null;
      const step = stepByEvent.get(index);
      if (!step) return;
      setPinned(false);
      const at = blockOf.get(step.index);
      if (at === undefined) {
        // Its row exists only once the unfiltered blocks have rendered; the effect below finishes the jump.
        pending.current = step.index;
        onShow("all");
        return;
      }
      const run = foldedRun(blocks[at]!, step.index);
      if (run !== undefined && run !== step.index && !openGroups.has(run)) toggleGroup(run);
      reveal(step.index, true);
    },
    [stepByEvent, blocks, blockOf, openGroups, toggleGroup, reveal, onShow],
  );
  useEffect(() => {
    if (pending.current != null && blockOf.has(pending.current)) jump(pending.current);
  }, [blockOf, jump]);

  const revealed = useRef<number | null>(null);
  const select = useCallback(
    (index: number, inspect: boolean) => {
      revealed.current = index;
      onSelect(index, inspect);
    },
    [onSelect],
  );
  useEffect(() => {
    if (selected != null && selected !== revealed.current) jump(selected);
    revealed.current = selected;
  }, [selected, jump]);

  const height = virtual.getTotalSize();
  useLayoutEffect(() => {
    const el = scroller.current;
    if (running && pinned && el) el.scrollTop = el.scrollHeight;
  }, [running, pinned, height]);

  const move = (delta: number) => {
    if (nav.length === 0) return;
    const at = selected == null ? -1 : nav.findLastIndex((i) => i <= selected);
    const next = nav[Math.max(0, Math.min(nav.length - 1, at + delta))]!;
    setPinned(false);
    select(next, false);
    reveal(next, false);
  };
  const toggleSelected = () => {
    if (selected == null) return;
    const block = blocks[blockOf.get(selected) ?? -1];
    if (block && foldedRun(block, selected) === selected && !openGroups.has(selected)) toggleGroup(selected);
    else toggleExpanded(selected);
  };
  useHotkeys(
    {
      j: () => move(1),
      k: () => move(-1),
      ArrowDown: () => move(1),
      ArrowUp: () => move(-1),
      Enter: () => selected != null && onSelect(selected, true),
      " ": toggleSelected,
      e: () => {
        const errors = steps.filter(isError).map((s) => s.index);
        const next = errors.find((i) => i > (selected ?? -1)) ?? errors[0];
        if (next === undefined) return;
        select(next, false);
        jump(next);
      },
    },
    hotkeys,
  );

  const onPick = useCallback((index: number) => select(index, true), [select]);
  const range = virtual.range;
  const first = range && blocks[range.startIndex];
  const last = range && blocks[Math.min(range.endIndex, blocks.length - 1)];
  const items = virtual.getVirtualItems();

  return (
    <div className="trace">
      <div className="trace-head">
        <Scrubber
          steps={steps}
          startMs={startMs}
          selected={selected}
          visible={first && last ? [blockIndexes(first)[0]!, blockIndexes(last).at(-1)!] : null}
          anomalies={[...anomalies.keys()]}
          onScrub={(index) => {
            select(index, false);
            jump(index);
          }}
        />
        {available.length > 2 && (
          <div className="filters" role="group" aria-label={t.trace.show}>
            {available.map((value) => (
              <button key={value} className="toggle" data-swatch={value} aria-pressed={filter === value} onClick={() => onShow(value)}>
                {t.trace.filter[value]}
              </button>
            ))}
          </div>
        )}
      </div>

      <div
        className="scroll stream"
        ref={scroller}
        onWheel={(e) => {
          const el = e.currentTarget;
          if (e.deltaY < 0 && el.scrollHeight > el.clientHeight) setPinned(false);
        }}
        onScroll={(e) => {
          const el = e.currentTarget;
          if (running && !pinned && el.scrollHeight - el.scrollTop - el.clientHeight < 8) setPinned(true);
        }}
      >
        <div className="virtual" style={{ height }}>
          <div className="virtual-window" style={{ transform: `translateY(${items[0]?.start ?? 0}px)` }}>
            {items.map((item) => {
              const block = blocks[item.index]!;
              const holds = selected != null && blockOf.get(selected) === item.index;
              return (
                <div key={item.key} data-index={item.index} ref={virtual.measureElement}>
                  <BlockView
                    block={block}
                    startMs={startMs}
                    selected={holds ? selected : null}
                    expanded={expanded}
                    openGroups={openGroups}
                    anomalies={anomalies}
                    sessions={childSessions}
                    onSelect={onPick}
                    onToggle={toggleExpanded}
                    onToggleGroup={toggleGroup}
                    onOpenSession={onOpenSession}
                  />
                </div>
              );
            })}
          </div>
        </div>
      </div>
      {running && !pinned && (
        <button className="button jump" onClick={() => setPinned(true)}>
          <Icon name="down" size={14} />
          {t.trace.followLatest}
        </button>
      )}
    </div>
  );
}

/** Index of the first step of the folded run containing `index`, if there is one. */
function foldedRun(block: Block, index: number): number | undefined {
  if (block.type !== "episode") return undefined;
  for (const run of groupActions(block.actions))
    if (run.type === "group" && run.steps.some((s: ActionStep) => s.index === index)) return run.steps[0]!.index;
  return undefined;
}

function useToggleSet(): [ReadonlySet<number>, (index: number) => void] {
  const [set, update] = useState<ReadonlySet<number>>(new Set());
  const toggle = useCallback((index: number) => {
    update((prev) => {
      const next = new Set(prev);
      if (!next.delete(index)) next.add(index);
      return next;
    });
  }, []);
  return [set, toggle];
}
