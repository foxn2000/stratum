import type { SessionDetail, SessionSummary } from "../api";
import { folderName, HARNESS_LABEL, homePath, shortId, tailPath } from "../lib/format";
import { type Locale, type Messages, useMessages } from "../lib/i18n";
import type { Route, View } from "../lib/route";
import type { ThemeChoice } from "../lib/theme";
import { HarnessMark } from "./HarnessMark";
import { Icon } from "./Icon";
import { LanguageSwitch, ThemeSwitch } from "./Preferences";

const VIEWS: View[] = ["trajectory", "lineage", "cohort"];

interface Props {
  view: View;
  route: Route;
  /** Root session first, open session last. */
  path: SessionSummary[];
  detail: SessionDetail | null;
  listOpen: boolean;
  inspecting: boolean;
  theme: ThemeChoice;
  onTheme: (theme: ThemeChoice) => void;
  onLocale: (locale: Locale) => void;
  onView: (view: View) => void;
  onOpenSession: (id: string) => void;
  onToggleList: () => void;
  onToggleInspector: () => void;
}

export function Header(props: Props) {
  const { view, route, path, detail, listOpen, inspecting, onView, onOpenSession, onToggleList, onToggleInspector } = props;
  const t = useMessages();
  const session = detail?.summary;
  return (
    <header className="header">
      <div className="header-row">
        <button className="icon-button" aria-label={t.toggleList} title={t.toggleList} aria-pressed={listOpen} onClick={onToggleList}>
          <Icon name="sidebar" />
        </button>
        {view === "cohort" ? (
          <h1 className="truncate">{scopeName(route, t)}</h1>
        ) : (
          <nav className="crumbs" aria-label={t.view.lineage}>
            {path.slice(0, -1).map((s) => (
              <span key={s.id} className="crumb">
                <button onClick={() => onOpenSession(s.id)} title={s.title}>
                  <HarnessMark harness={s.harness} />
                  <span>{HARNESS_LABEL[s.harness]}</span>
                  <code>{shortId(s.native_id)}</code>
                </button>
                <Icon name="chevron" size={12} />
              </span>
            ))}
            {session && (
              <span className="crumb" data-current>
                <HarnessMark harness={session.harness} />
                <h1 className="truncate" title={session.title}>
                  {session.title}
                </h1>
              </span>
            )}
          </nav>
        )}
        <div className="segmented views" role="tablist" aria-label={t.viewSwitch}>
          {VIEWS.map((value) => (
            <button key={value} role="tab" aria-selected={view === value} onClick={() => onView(value)}>
              {t.view[value]}
            </button>
          ))}
        </div>
        <ThemeSwitch theme={props.theme} onTheme={props.onTheme} />
        <LanguageSwitch onLocale={props.onLocale} />
        <button
          className="icon-button"
          aria-label={t.toggleInspector}
          title={t.toggleInspector}
          aria-pressed={inspecting && view !== "cohort"}
          disabled={view === "cohort"}
          onClick={onToggleInspector}
        >
          <Icon name="inspector" />
        </button>
      </div>
      {session && view !== "cohort" && <Facts session={session} reasoningRatio={detail.insights.reasoning_ratio} />}
    </header>
  );
}

function Facts({ session: s, reasoningRatio }: { session: SessionSummary; reasoningRatio: number | null }) {
  const t = useMessages();
  const tokens = s.token_usage.input_tokens + s.token_usage.output_tokens;
  return (
    <div className="header-facts facts num">
      {s.status === "running" && <span className="live">{t.status.running}</span>}
      {(s.status === "failed" || s.status === "interrupted") && (
        <span className={s.status === "failed" ? "danger" : "warn"}>{t.status[s.status]}</span>
      )}
      {s.model && <span>{s.model}</span>}
      <span>{t.duration(s.duration_ms)}</span>
      {tokens > 0 && <span>{t.tokens(tokens)}</span>}
      {reasoningRatio != null && reasoningRatio > 0 && <span title={t.reasoningShareHint}>{t.reasoningShare(reasoningRatio)}</span>}
      {s.cwd && (
        <code className="truncate" title={homePath(s.cwd)}>
          {tailPath(s.cwd)}
        </code>
      )}
      {s.git_branch && (
        <span className="branch truncate">
          <Icon name="branch" size={12} />
          <code>{s.git_branch}</code>
        </span>
      )}
    </div>
  );
}

function scopeName(route: Route, t: Messages): string {
  if (route.dataset) return route.dataset;
  if (route.project != null) return route.project ? folderName(route.project) : t.projects.noFolder;
  if (route.source === "all") return t.allTrajectories;
  if (route.source === "live") return t.live;
  if (route.source === "hf_dataset") return t.datasets;
  return HARNESS_LABEL[route.source];
}
