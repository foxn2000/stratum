import type { CognitivePhase, EventOf, LineageEdge, SessionDetail } from "../api";

interface StepBase {
  /** Index of the first event in this step; also its identity for selection. */
  index: number;
  startMs: number | null;
  durationMs: number | null;
}

export type ReasoningStep = StepBase & { type: "reasoning"; event: EventOf<"reasoning">; phase: CognitivePhase | null };
export type ActionStep = StepBase & {
  type: "action";
  call: EventOf<"tool_call"> | null;
  result: EventOf<"tool_result"> | null;
  resultUnavailable?: boolean;
  links: LineageEdge[];
};
export type TextStep = StepBase & {
  type: "prompt" | "output" | "state";
  event: EventOf<"user_prompt"> | EventOf<"assistant_output"> | EventOf<"system_or_state">;
};
export type Step = ReasoningStep | ActionStep | TextStep;

/** One row of the stream: a standalone message, or reasoning with the actions it led to. */
export type Block =
  | { type: "message"; step: TextStep }
  | { type: "episode"; reasoning: ReasoningStep[]; actions: ActionStep[] };

export type StepFilter = "all" | "reasoning" | "edits" | "shell" | "errors" | "subagents";

export interface Trajectory {
  steps: Step[];
  blocks: Block[];
  /** Maps every event index (including results) to the step that contains it. */
  stepByEvent: Map<number, Step>;
  startMs: number;
}

export const isError = (s: Step): boolean =>
  s.type === "action" && !!s.result && (s.result.is_error || (s.result.exit_code ?? 0) !== 0);

export function buildTrajectory({ summary, events, lineage, insights }: SessionDetail): Trajectory {
  const steps: Step[] = [];
  const stepByEvent = new Map<number, Step>();
  const byCall = new Map<string, ActionStep>();
  let lastAction: ActionStep | null = null;
  let previousMs: number | null = null;

  const add = <S extends Step>(step: S): S => {
    steps.push(step);
    stepByEvent.set(step.index, step);
    return step;
  };
  const link = (step: ActionStep, edge: LineageEdge) => {
    if (!step.links.some((l) => l.child_session_id === edge.child_session_id)) step.links.push(edge);
  };

  for (const e of events) {
    const base = { index: e.index, startMs: e.timestamp_ms, durationMs: e.duration_ms };
    switch (e.kind) {
      case "reasoning":
        // Harnesses that log no duration stamp a block when it ends, so the gap before it is its duration.
        add({
          ...base,
          durationMs: e.duration_ms ?? gap(previousMs, e.timestamp_ms),
          type: "reasoning",
          event: e,
          phase: e.phase ?? insights.phases[e.index] ?? null,
        });
        break;
      case "tool_call":
        lastAction = add({ ...base, type: "action", call: e, result: null, resultUnavailable: summary.harness === "cursor", links: [] });
        byCall.set(e.call_id, lastAction);
        break;
      case "tool_result": {
        const action = byCall.get(e.call_id);
        if (action) {
          action.result = e;
          action.durationMs ??= e.duration_ms ?? gap(action.startMs, e.timestamp_ms);
          stepByEvent.set(e.index, action);
        } else {
          lastAction = add({ ...base, type: "action", call: null, result: e, links: [] });
        }
        break;
      }
      case "subagent_spawn": {
        const parent = stepByEvent.get(e.link.parent_event_index);
        const action: ActionStep =
          parent?.type === "action"
            ? parent
            : (lastAction ?? add({ ...base, type: "action", call: null, result: null, links: [] }));
        link(action, e.link);
        stepByEvent.set(e.index, action);
        break;
      }
      case "user_prompt":
        add({ ...base, durationMs: null, type: "prompt", event: e });
        break;
      case "assistant_output":
        add({ ...base, type: "output", event: e });
        break;
      case "system_or_state":
        add({ ...base, type: "state", event: e });
    }
    previousMs = e.timestamp_ms ?? previousMs;
  }

  // The resolver may link a call without emitting a subagent_spawn event.
  for (const edge of lineage.edges) {
    const step = edge.parent_session_id === summary.id && stepByEvent.get(edge.parent_event_index);
    if (step && step.type === "action") link(step, edge);
  }

  return { steps, blocks: toBlocks(steps), stepByEvent, startMs: summary.started_at_ms };
}

const gap = (from: number | null, to: number | null) => (from != null && to != null && to >= from ? to - from : null);

function toBlocks(steps: Step[]): Block[] {
  const blocks: Block[] = [];
  for (const step of steps) {
    const last = blocks.at(-1);
    if (step.type === "reasoning") {
      if (last?.type === "episode" && last.actions.length === 0) last.reasoning.push(step);
      else blocks.push({ type: "episode", reasoning: [step], actions: [] });
    } else if (step.type === "action") {
      if (last?.type === "episode") last.actions.push(step);
      else blocks.push({ type: "episode", reasoning: [], actions: [step] });
    } else {
      blocks.push({ type: "message", step });
    }
  }
  return blocks;
}

const matches: Record<Exclude<StepFilter, "all" | "reasoning">, (s: ActionStep) => boolean> = {
  edits: (s) => s.call?.category === "file_edit",
  shell: (s) => s.call?.category === "shell",
  errors: isError,
  subagents: (s) => s.links.length > 0 || s.call?.category === "subagent" || s.call?.spawn_hint != null,
};

/** Action filters keep the reasoning that led to each match, so a hit is never shown without its cause. */
export function filterBlocks(blocks: Block[], filter: StepFilter): Block[] {
  if (filter === "all") return blocks;
  const out: Block[] = [];
  for (const block of blocks) {
    if (block.type !== "episode") continue;
    if (filter === "reasoning") {
      if (block.reasoning.length) out.push({ ...block, actions: [] });
    } else {
      const actions = block.actions.filter(matches[filter]);
      if (actions.length) out.push({ ...block, actions });
    }
  }
  return out;
}

export type ActionRun = { type: "one"; step: ActionStep } | { type: "group"; steps: ActionStep[] };

const isExploration = (s: ActionStep) =>
  (s.call?.category === "file_read" || s.call?.category === "search") && !isError(s) && s.links.length === 0;

/** Folds three or more consecutive successful reads/searches into one expandable run. */
export function groupActions(actions: ActionStep[]): ActionRun[] {
  const out: ActionRun[] = [];
  let run: ActionStep[] = [];
  const flush = () => {
    if (run.length >= 3) out.push({ type: "group", steps: run });
    else out.push(...run.map((step) => ({ type: "one" as const, step })));
    run = [];
  };
  for (const step of actions) {
    if (isExploration(step)) run.push(step);
    else {
      flush();
      out.push({ type: "one", step });
    }
  }
  flush();
  return out;
}

/** Steps reachable with j / k. A folded run is a single stop. */
export function navigableSteps(blocks: Block[], openGroups: ReadonlySet<number>): number[] {
  const out: number[] = [];
  for (const block of blocks) {
    if (block.type === "message") {
      out.push(block.step.index);
      continue;
    }
    out.push(...block.reasoning.map((s) => s.index));
    for (const run of groupActions(block.actions)) {
      if (run.type === "one") out.push(run.step.index);
      else if (openGroups.has(run.steps[0]!.index)) out.push(...run.steps.map((s) => s.index));
      else out.push(run.steps[0]!.index);
    }
  }
  return out;
}

export function blockIndexes(block: Block): number[] {
  return block.type === "message"
    ? [block.step.index]
    : [...block.reasoning.map((s) => s.index), ...block.actions.map((s) => s.index)];
}

export function diffStat(diff: string): { added: number; removed: number } {
  let added = 0;
  let removed = 0;
  for (const line of diff.split("\n")) {
    if (line.startsWith("+") && !line.startsWith("+++")) added++;
    else if (line.startsWith("-") && !line.startsWith("---")) removed++;
  }
  return { added, removed };
}

export type ScrubTone = "reasoning" | "backtrack" | "action" | "edit" | "link" | "error" | "message";

export interface ScrubSlot {
  step: Step;
  x: number;
  width: number;
  tone: ScrubTone;
}

/** Lays steps end to end in 0..1, proportional to duration, with a floor so instant steps stay visible. */
export function scrubSlots(steps: Step[]): ScrubSlot[] {
  if (steps.length === 0) return [];
  const floor = Math.min(0.003, 0.5 / steps.length);
  const total = steps.reduce((sum, s) => sum + (s.durationMs ?? 0), 0);
  const free = 1 - floor * steps.length;
  let x = 0;
  return steps.map((step) => {
    const width = total > 0 ? floor + (free * (step.durationMs ?? 0)) / total : 1 / steps.length;
    const slot = { step, x, width, tone: tone(step) };
    x += width;
    return slot;
  });
}

function tone(step: Step): ScrubTone {
  if (step.type === "reasoning") return step.phase === "backtrack" ? "backtrack" : "reasoning";
  if (step.type !== "action") return "message";
  if (isError(step)) return "error";
  if (step.links.length > 0) return "link";
  return step.call?.category === "file_edit" ? "edit" : "action";
}

