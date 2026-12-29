import { useState } from "react";
import { percent } from "../lib/format";
import { useMessages } from "../lib/i18n";
import { Icon } from "./Icon";

interface HistogramProps {
  title: string;
  values: number[];
  /** Upper bound of the axis; values above it are counted in the last bin. */
  max: number;
  format: (value: number) => string;
}

const BINS = 20;

export function Histogram({ title, values, max, format }: HistogramProps) {
  const t = useMessages();
  const [hover, setHover] = useState<number | null>(null);
  const bins = histogram(values, max);
  const peak = Math.max(...bins, 1);
  const size = max / BINS;
  const sorted = [...values].sort((a, b) => a - b);
  const median = sorted[Math.floor(sorted.length / 2)] ?? 0;
  return (
    <figure className="chart">
      <figcaption>
        <h3>{title}</h3>
        <span className="num muted">
          {hover == null ? t.cohort.median(format(median)) : t.cohort.bin(format(hover * size), format((hover + 1) * size), bins[hover]!)}
        </span>
      </figcaption>
      <div className="bins" role="img" aria-label={t.cohort.chart(title, values.length, format(median))} onPointerLeave={() => setHover(null)}>
        {bins.map((n, i) => (
          <span key={i} onPointerEnter={() => setHover(i)}>
            <i style={{ height: n ? `max(2px, ${(n / peak) * 100}%)` : 0 }} />
          </span>
        ))}
      </div>
      <div className="bin-axis num">
        <span>{format(0)}</span>
        <span>{format(max / 2)}</span>
        <span>{values.some((v) => v > max) ? t.cohort.orMore(format(max)) : format(max)}</span>
      </div>
    </figure>
  );
}

export function histogram(values: number[], max: number): number[] {
  const bins = Array<number>(BINS).fill(0);
  for (const v of values) bins[Math.max(0, Math.min(BINS - 1, Math.floor((v / max) * BINS)))]!++;
  return bins;
}

/** A round axis bound that covers 95% of values, so one huge session does not flatten the rest. */
export function niceMax(values: number[]): number {
  const sorted = [...values].sort((a, b) => a - b);
  const bound = Math.max(1, sorted[Math.floor((sorted.length - 1) * 0.95)] ?? 1);
  const power = 10 ** Math.floor(Math.log10(bound));
  return ([1, 1.5, 2, 3, 5, 7.5, 10].find((m) => m * power >= bound) ?? 10) * power;
}

export interface BarAction {
  title: string;
  pressed: boolean;
  run: () => void;
}

interface BarsProps {
  title: string;
  counts: Record<string, number>;
  label?: (key: string) => string;
  /** Show each value as a share of the total. */
  share?: boolean;
  /** What clicking a row does. Rows without an action are plain. */
  action?: (key: string) => BarAction | null;
}

export function Bars({ title, counts, label = (k) => k, share, action }: BarsProps) {
  const t = useMessages();
  const [all, setAll] = useState(false);
  const entries = Object.entries(counts).sort((a, b) => b[1] - a[1]);
  if (entries.length === 0) return null;
  const peak = entries[0]![1];
  const total = entries.reduce((sum, [, n]) => sum + n, 0);
  const shown = all ? entries : entries.slice(0, 7);
  return (
    <figure className="chart">
      <figcaption>
        <h3>{title}</h3>
      </figcaption>
      <div className="bars">
        {shown.map(([key, n]) => {
          const row = (
            <>
              <span className="truncate">{label(key)}</span>
              <span className="bar-track">
                <i style={{ width: `${(n / peak) * 100}%` }} />
              </span>
              <span className="num">{share ? percent(n / total) : n.toLocaleString("en-US")}</span>
            </>
          );
          const act = action?.(key);
          return act ? (
            <button key={key} title={act.title} aria-pressed={act.pressed} onClick={act.run}>
              {row}
              <Icon name={act.pressed ? "close" : "chevron"} size={12} />
            </button>
          ) : (
            <div key={key}>{row}</div>
          );
        })}
      </div>
      {shown.length < entries.length && (
        <button className="link" onClick={() => setAll(true)}>
          {t.showMore(entries.length - shown.length)}
        </button>
      )}
    </figure>
  );
}
