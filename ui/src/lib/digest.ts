import type { CognitivePhase, SessionDetail, SessionStatus, SessionSummary } from "../api";
import { HARNESS_LABEL, plural } from "./format";
import { type Locale, type Messages, MESSAGES } from "./i18n";
import { childLinks } from "./lineage";

const QUOTE_MIN_CHARS = 40;
const QUOTE_MAX_CHARS = 180;

/** One sentence builder per fact, so each language keeps its own word order. */
interface Voice {
  task: (agent: string | null, title: string, ms: number | null, running: boolean) => string;
  noReasoning: string;
  doing: Partial<Record<CognitivePhase, string>>;
  reasoning: (steps: number, top: string[], pivots: string[]) => string;
  delegation: (tasks: number, agents: string[]) => string;
  warnings: (count: number, first: string) => string;
  failures: (count: number) => string;
  running: string;
  graded: (passed: boolean) => string;
  ended: Partial<Record<SessionStatus, string>>;
  unknownEnd: string;
  outcome: (result: string, last: string | null) => string;
}

const VOICES: Record<Locale, Voice> = {
  en: {
    task: (agent, title, ms, running) =>
      `${agent ?? "The agent"} ${running ? "has been working" : "worked"}${ms ? ` for ${roughly(ms, ["second", "minute", "hour"], plural)}` : ""} on “${title}”.`,
    noReasoning: "The log contains no reasoning.",
    doing: {
      orient: "getting oriented",
      hypothesize: "forming hypotheses",
      plan: "planning",
      act: "carrying out changes",
      verify: "checking results",
    },
    reasoning: (steps, top, pivots) => {
      const focus = top.length ? `Its reasoning went mostly into ${listEn(top)}` : `It recorded ${plural(steps, "reasoning step")}`;
      if (pivots.length === 0) return `${focus}.`;
      return `${focus}, and it changed course ${pivots.length === 1 ? "once" : `${pivots.length} times, the first time`}: “${pivots[0]}”.`;
    },
    delegation: (tasks, agents) => `It delegated ${plural(tasks, "task")} to ${listEn(agents)}.`,
    warnings: (n, first) => (n === 1 ? `${first}.` : `${plural(n, "warning")} came up, starting with this: ${first}.`),
    failures: (n) => `${plural(n, "tool call")} failed along the way.`,
    running: "The run is still running.",
    graded: (passed) => (passed ? "The run passed grading" : "The run did not pass grading"),
    ended: { failed: "The run failed", interrupted: "The run was interrupted", completed: "The run finished" },
    unknownEnd: "The log does not say how it ended",
    outcome: (result, last) => (last ? `${result}, and its last message was “${last}”.` : `${result}.`),
  },
  ja: {
    task: (agent, title, ms, running) => {
      const time = ms ? roughly(ms, ["秒", "分", "時間"], (n, unit) => `${n}${unit}`) : "";
      if (running) return `${agent ?? "エージェント"}が「${title}」に取り組んでいます。${time && `開始から約${time}が経過しました。`}`;
      return `${agent ?? "エージェント"}が${time && `約${time}かけて`}「${title}」に取り組みました。`;
    },
    noReasoning: "ログに推論の記録はありません。",
    doing: { orient: "状況の把握", hypothesize: "仮説の検討", plan: "計画", act: "変更作業", verify: "結果の検証" },
    reasoning: (steps, top, pivots) => {
      const focus = top.length ? `推論の多くは${top.join("と")}に充てられています。` : `推論は${steps}ステップ記録されています。`;
      if (pivots.length === 0) return focus;
      return `${focus}途中で${pivots.length}回方針を変えており、${pivots.length > 1 ? "最初の" : "その"}ときの考えは「${pivots[0]}」です。`;
    },
    delegation: (tasks, agents) => `${agents.join("と")}に${tasks}件の作業を任せました。`,
    warnings: (n, first) => (n === 1 ? `${first}。` : `警告が${n}件あり、最初のものは「${first}」です。`),
    failures: (n) => `途中でツールの呼び出しが${n}回失敗しました。`,
    running: "現在も実行中です。",
    graded: (passed) => (passed ? "採点の結果は合格でした。" : "採点の結果は不合格でした。"),
    ended: { failed: "実行は失敗しました。", interrupted: "実行は中断されました。", completed: "実行は完了しました。" },
    unknownEnd: "どのように終わったかはログに記録されていません。",
    outcome: (result, last) => (last ? `${result}最後のメッセージは「${last}」です。` : result),
  },
};

/** Three to five plain sentences: the task, the reasoning, delegated work, trouble, and the outcome. Reads well aloud. */
export function buildDigest(detail: SessionDetail, t: Messages = MESSAGES.en): string {
  const voice = VOICES[t.locale];
  const parts = [task(detail.summary, voice), reasoning(detail, voice), delegation(detail, voice), trouble(detail, voice, t), outcome(detail, voice)];
  return parts.filter(Boolean).join(t.locale === "ja" ? "" : " ");
}

function task(s: SessionSummary, voice: Voice): string {
  const agent = s.harness === "hf_dataset" ? s.model : HARNESS_LABEL[s.harness];
  return voice.task(agent, excerpt(s.title), s.duration_ms, s.status === "running");
}

function reasoning({ events, insights }: SessionDetail, voice: Voice): string {
  const counts = new Map<string, number>();
  const pivots: string[] = [];
  let steps = 0;
  for (const e of events) {
    if (e.kind !== "reasoning") continue;
    steps++;
    const phase = e.phase ?? insights.phases[e.index];
    if (phase === "backtrack") pivots.push(excerpt(e.content));
    const doing = phase && voice.doing[phase];
    if (doing) counts.set(doing, (counts.get(doing) ?? 0) + 1);
  }
  if (steps === 0) return voice.noReasoning;
  const top = [...counts].sort((a, b) => b[1] - a[1]).slice(0, 2).map(([doing]) => doing);
  return voice.reasoning(steps, top, pivots);
}

function delegation({ lineage, summary }: SessionDetail, voice: Voice): string {
  const children = childLinks(lineage, summary.id).map((l) => l.child);
  return children.length ? voice.delegation(children.length, [...new Set(children.map((c) => HARNESS_LABEL[c.harness]))]) : "";
}

function trouble({ insights: { anomalies }, summary }: SessionDetail, voice: Voice, t: Messages): string {
  const first = anomalies[0] && t.anomaly(anomalies[0]).trim().replace(/[.。]$/, "");
  if (first) return voice.warnings(anomalies.length, first);
  return summary.error_count > 0 ? voice.failures(summary.error_count) : "";
}

function outcome({ summary: s, events }: SessionDetail, voice: Voice): string {
  if (s.status === "running") return voice.running;
  const last = events.findLast((e) => e.kind === "assistant_output")?.content;
  return voice.outcome(s.resolved != null ? voice.graded(s.resolved) : (voice.ended[s.status] ?? voice.unknownEnd), last?.trim() ? excerpt(last) : null);
}

/** The opening of a message, up to the first sentence end that says enough ("Done." alone does not), without Markdown marks, headings or code blocks. */
function excerpt(markdown: string): string {
  const prose = markdown.replace(/^```[^]*?^```/gm, "").replace(/^#+ .*$/gm, "").replace(/[`*]/g, "").trim() || markdown.trim();
  let opening = "";
  for (const { segment } of new Intl.Segmenter(undefined, { granularity: "sentence" }).segment(prose)) {
    opening += segment;
    if (opening.length >= QUOTE_MIN_CHARS) break;
  }
  const text = opening.replace(/\s+/g, " ").trim().replace(/[.。]$/, "");
  return text.length > QUOTE_MAX_CHARS ? `${text.slice(0, QUOTE_MAX_CHARS).replace(/\s+\S*$/, "")}…` : text;
}

const listEn = (items: string[]) => (items.length < 2 ? items.join("") : `${items.slice(0, -1).join(", ")} and ${items.at(-1)}`);

/** Units spelled out, because a speech engine reads "4m 50s" as letters. */
function roughly(ms: number, [second, minute, hour]: [string, string, string], format: (n: number, unit: string) => string): string {
  const seconds = Math.max(1, Math.round(ms / 1000));
  if (seconds < 90) return format(seconds, second);
  const minutes = Math.round(seconds / 60);
  return minutes < 90 ? format(minutes, minute) : format(Math.round(minutes / 60), hour);
}
