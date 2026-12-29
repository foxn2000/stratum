import type { HarnessKind } from "../api";
import { HARNESS_LABEL } from "../lib/format";
import { useMessages } from "../lib/i18n";
import type { Source } from "../lib/route";
import { HarnessMark } from "./HarnessMark";
import { Icon } from "./Icon";

const HARNESSES: HarnessKind[] = ["codex", "claude_code", "opencode", "pi", "mini_swe_agent", "deepseek_harness"];

interface Props {
  source: Source;
  onSource: (source: Source) => void;
  onImport: () => void;
}

export function SourceRail({ source, onSource, onImport }: Props) {
  const t = useMessages();
  const item = (value: Source, label: string, icon: React.ReactNode) => (
    <button key={value} className="rail-item" aria-label={label} data-tip={label} aria-pressed={source === value} onClick={() => onSource(value)}>
      {icon}
    </button>
  );
  return (
    <nav className="rail" aria-label={t.sources}>
      <div className="rail-group">
        {item("all", t.allTrajectories, <Icon name="all" />)}
        {item("live", t.live, <Icon name="live" />)}
      </div>
      <div className="rail-group">{HARNESSES.map((h) => item(h, HARNESS_LABEL[h], <HarnessMark harness={h} />))}</div>
      <div className="rail-group">{item("hf_dataset", t.datasets, <HarnessMark harness="hf_dataset" />)}</div>
      <div className="rail-group rail-end">
        <button className="rail-item" aria-label={t.importOrExport} data-tip={t.importOrExport} onClick={onImport}>
          <Icon name="import" />
        </button>
      </div>
    </nav>
  );
}
