import type {
  CognitivePhase,
  EventFullPayload,
  EventKind,
  HarnessKind,
  LineageEdge,
  Relation,
  SessionSummary,
  SpawnHint,
  ToolCategory,
  TrajectoryEvent,
} from "../types";

export interface MockSession {
  summary: SessionSummary;
  events: TrajectoryEvent[];
  edges: LineageEdge[];
  /** Full payloads for steps whose previews are truncated. */
  full: Map<number, Partial<EventFullPayload>>;
}

export type SessionSeed = Pick<SessionSummary, "id" | "harness" | "title" | "started_at_ms"> & Partial<SessionSummary>;

const PREVIEW_CHARS = 1600;

/** Writes a trajectory on a running clock, so timestamps, durations and counts always agree. */
export class TrajectoryBuilder {
  readonly events: TrajectoryEvent[] = [];
  readonly edges: LineageEdge[] = [];
  readonly full = new Map<number, Partial<EventFullPayload>>();
  private clock: number;
  private turn = 0;
  private reasoningTokens = 0;

  constructor(private seed: SessionSeed) {
    this.clock = seed.started_at_ms;
  }

  get now() {
    return this.clock;
  }

  private push(kind: EventKind, seconds: number | null = null) {
    const index = this.events.length;
    this.events.push({
      id: `${this.seed.id}#${index}`,
      index,
      turn_index: this.turn,
      timestamp_ms: this.clock,
      duration_ms: seconds == null ? null : seconds * 1000,
      ...kind,
    });
    this.clock += (seconds ?? 0) * 1000;
    return index;
  }

  user(content: string) {
    this.turn++;
    this.push({ kind: "user_prompt", content });
    return this;
  }

  think(phase: CognitivePhase | null, content: string, seconds: number, tokens = Math.round(content.length / 3.6)) {
    this.reasoningTokens += tokens;
    this.push({ kind: "reasoning", content, summary: null, phase, token_count: tokens }, seconds);
    return this;
  }

  say(content: string) {
    this.push({ kind: "assistant_output", content }, 2);
    return this;
  }

  state(label: string, detail: string) {
    this.push({ kind: "system_or_state", label, detail });
    return this;
  }

  tool(
    category: ToolCategory,
    name: string,
    o: {
      args?: Record<string, unknown>;
      command?: string;
      path?: string;
      out?: string;
      diff?: string;
      exit?: number;
      error?: boolean;
      sec?: number;
      hint?: Partial<SpawnHint> & { harness: HarnessKind };
      pending?: boolean;
    },
  ) {
    const call_id = `call_${this.events.length.toString(36)}${this.seed.id.length}`;
    const args = JSON.stringify(o.args ?? (o.command ? { command: o.command } : { path: o.path }), null, 2);
    const index = this.push({
      kind: "tool_call",
      call_id,
      tool_name: name,
      category,
      arguments_preview: args.slice(0, 400),
      command: o.command ?? null,
      target_path: o.path ?? null,
      spawn_hint: o.hint ? { native_id: null, cwd: null, model: null, prompt: null, ...o.hint } : null,
    });
    if (args.length > 400) this.full.set(index, { arguments: args });
    if (o.pending) return this;
    this.clock += (o.sec ?? 0.05) * 1000;
    const out = o.out ?? "";
    const result = this.push({
      kind: "tool_result",
      call_id,
      tool_name: name,
      is_error: o.error ?? (o.exit ?? 0) !== 0,
      exit_code: category === "shell" ? (o.exit ?? 0) : null,
      output_preview: out.slice(0, PREVIEW_CHARS),
      output_byte_len: new TextEncoder().encode(out).length,
      has_more: out.length > PREVIEW_CHARS,
      diff_preview: o.diff ?? null,
    });
    this.full.set(result, { output: out, diff: o.diff ?? null });
    return this;
  }

  run(command: string, out: string, sec = 1, exit = 0) {
    return this.tool("shell", this.seed.harness === "codex" ? "exec_command" : "Bash", { command, out, sec, exit });
  }
  read(path: string, lines: string, out = "") {
    return this.tool("file_read", "Read", { path: `${path}:${lines}`, args: { path, lines }, out, sec: 0.04 });
  }
  search(pattern: string, path: string, out: string) {
    return this.tool("search", "Grep", { command: pattern, path, args: { pattern, path }, out, sec: 0.12 });
  }
  edit(path: string, diff: string) {
    return this.tool("file_edit", this.seed.harness === "codex" ? "apply_patch" : "Edit", { path, diff, sec: 0.09 });
  }

  /** Links the most recent tool call to a child session. */
  link(child: string, relation: Relation, confidence: number, evidence: string) {
    const call = this.events.findLast((e) => e.kind === "tool_call");
    const edge: LineageEdge = {
      parent_session_id: this.seed.id,
      parent_event_index: call?.index ?? 0,
      child_session_id: child,
      relation,
      confidence,
      evidence_reason: evidence,
    };
    this.edges.push(edge);
    this.push({ kind: "subagent_spawn", link: edge });
    return this;
  }

  build(): MockSession {
    const running = this.seed.status === "running";
    const count = (k: EventKind["kind"]) => this.events.filter((e) => e.kind === k).length;
    const output = 900 + this.events.length * 210;
    const [prefix, ...rest] = this.seed.id.split(":");
    const summary: SessionSummary = {
      native_id: rest.join(":") || prefix!,
      source_kind: "local",
      dataset_name: null,
      cwd: null,
      git_branch: null,
      model: null,
      provider: null,
      status: "completed",
      ended_at_ms: running ? null : this.clock,
      duration_ms: this.clock - this.seed.started_at_ms,
      step_count: this.events.length,
      reasoning_step_count: count("reasoning"),
      tool_call_count: count("tool_call"),
      error_count: this.events.filter((e) => e.kind === "tool_result" && e.is_error).length,
      subagent_count: this.edges.length,
      parent_session_id: null,
      token_usage: {
        input_tokens: 14_000 + this.events.length * 2_350,
        output_tokens: output + this.reasoningTokens,
        reasoning_tokens: this.reasoningTokens,
        cached_tokens: 9_000 + this.events.length * 2_020,
        cost_usd: null,
      },
      reward: null,
      resolved: null,
      tags: [],
      source_path: "",
      ...this.seed,
    };
    return { summary, events: this.events, edges: this.edges, full: this.full };
  }
}
