import type { ToolCategory } from "../api";
import { type ActionStep, diffStat, isError } from "../lib/episodes";
import { type Messages, useMessages } from "../lib/i18n";
import { DiffView, Truncated } from "./Code";
import { Icon, type IconName } from "./Icon";

const ICONS: Record<ToolCategory, IconName> = {
  shell: "terminal",
  file_read: "file",
  file_edit: "edit",
  search: "search",
  subagent: "branch",
  web: "globe",
  other: "tool",
};
const VERBS = { file_read: "read", file_edit: "edit", search: "search", web: "fetch" } as const satisfies Partial<Record<ToolCategory, keyof Messages["trace"]>>;
const FAILURE_LINES = 8;

export function actionParts({ call, result }: ActionStep, t: Messages): { verb: string; target: string } {
  if (!call) return { verb: result?.tool_name ?? t.trace.subagent, target: "" };
  if (call.category === "shell" && call.command) return { verb: "$", target: call.command };
  const target = call.command ?? call.target_path ?? firstArgument(call.arguments_preview);
  const verb = call.category in VERBS ? t.trace[VERBS[call.category as keyof typeof VERBS]] : call.tool_name;
  return { verb, target };
}

export const actionLabel = (step: ActionStep, t: Messages) => {
  const { verb, target } = actionParts(step, t);
  return `${verb} ${target}`.trim();
};

/** The first string value of a JSON argument object, which is usually its description or path. */
function firstArgument(json: string): string {
  return /:\s*"((?:[^"\\]|\\.)*)/.exec(json)?.[1]?.replace(/\\n/g, " ") ?? "";
}

interface Props {
  step: ActionStep;
  selected: boolean;
  expanded: boolean;
  onSelect: (index: number) => void;
  onToggle: (index: number) => void;
}

export function ActionRow({ step, selected, expanded, onSelect, onToggle }: Props) {
  const t = useMessages();
  const { call, result } = step;
  const { verb, target } = actionParts(step, t);
  const failed = isError(step);
  const stat = result?.diff_preview ? diffStat(result.diff_preview) : null;
  const expandable = !!result && (!!result.diff_preview || !!result.output_preview);

  return (
    <div className="action" data-step={step.index}>
      <div className="action-line" data-selected={selected || undefined}>
        <button
          className="disclose"
          aria-label={expanded ? t.trace.hideOutput : t.trace.showOutput}
          aria-expanded={expanded}
          disabled={!expandable}
          onClick={() => onToggle(step.index)}
        >
          <Icon name="chevron" size={12} />
        </button>
        <button className="action-main" aria-pressed={selected} onClick={() => onSelect(step.index)} title={target}>
          <Icon name={ICONS[call?.category ?? "other"]} size={14} />
          <span className="verb">{verb}</span>
          <code className="target truncate">{target}</code>
          {failed && <span className="danger num">{result?.exit_code ? t.trace.exit(result.exit_code) : t.failed}</span>}
          {stat && (
            <span className="stat num">
              <span className="added">+{stat.added}</span>
              <span className="removed">−{stat.removed}</span>
            </span>
          )}
          <span className="time num">{result ? t.duration(step.durationMs) : step.resultUnavailable || step.links.length ? "" : <span className="live">{t.status.running}</span>}</span>
        </button>
      </div>
      {expanded && result ? (
        <div className="payload">
          {result.diff_preview ? <DiffView diff={result.diff_preview} /> : <pre>{result.output_preview}</pre>}
          {result.has_more && <Truncated byteLength={result.output_byte_len} />}
        </div>
      ) : (
        failed && result?.output_preview && (
          <div className="payload">
            <pre>{failureExcerpt(result.output_preview)}</pre>
          </div>
        )
      )}
    </div>
  );
}

/** Failures usually explain themselves at the first error line; otherwise the tail is the best guess. */
export function failureExcerpt(output: string): string {
  const lines = output.trimEnd().split("\n");
  if (lines.length <= FAILURE_LINES) return lines.join("\n");
  const at = lines.findIndex((l) => /panicked at|^\s*(error|fatal|traceback|assert\w*)\b.*[:(]|\bE\s{3}/i.test(l));
  const from = at < 0 ? lines.length - FAILURE_LINES : Math.min(at, lines.length - FAILURE_LINES);
  return lines.slice(from, from + FAILURE_LINES).join("\n");
}
