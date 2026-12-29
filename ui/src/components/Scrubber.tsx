import { memo, type PointerEvent, useMemo, useRef, useState } from "react";
import { type ScrubSlot, type ScrubTone, scrubSlots, type Step } from "../lib/episodes";
import { elapsed } from "../lib/format";
import { type Messages, useMessages } from "../lib/i18n";
import { actionLabel } from "./ActionRow";

const TONES: ScrubTone[] = ["message", "reasoning", "backtrack", "action", "edit", "link", "error"];
/** Reasoning runs along the top, what it caused along the bottom. y and height out of 30. */
const LANE = { reasoning: [3, 11], action: [17, 10], message: [3, 24] } as const;

interface Props {
  steps: Step[];
  startMs: number;
  selected: number | null;
  /** First and last step currently on screen. */
  visible: [number, number] | null;
  anomalies: number[];
  onScrub: (index: number) => void;
}

export function Scrubber({ steps, startMs, selected, visible, anomalies, onScrub }: Props) {
  const t = useMessages();
  const slots = useMemo(() => scrubSlots(steps), [steps]);
  const track = useRef<HTMLDivElement>(null);
  const [hover, setHover] = useState<ScrubSlot | null>(null);

  const slotAt = (e: PointerEvent) => {
    const box = track.current!.getBoundingClientRect();
    const x = (e.clientX - box.left) / box.width;
    return findSlot(slots, x);
  };
  const position = slots.findIndex((s) => s.step.index === selected);
  const current = slots[position];
  const empty = slots.length === 0;
  const from = visible && slots.find((s) => s.step.index === visible[0]);
  const to = visible && slots.find((s) => s.step.index === visible[1]);

  return (
    <div
      ref={track}
      className="scrubber"
      role="slider"
      tabIndex={empty ? -1 : 0}
      aria-label={t.trace.timeline}
      aria-disabled={empty || undefined}
      // 0 stands for "nothing selected", so the value is always within range.
      aria-valuemin={0}
      aria-valuemax={slots.length}
      aria-valuenow={position + 1}
      aria-valuetext={current ? stepLabel(current.step, t) : empty ? t.trace.noSteps : t.trace.nothingSelected}
      onPointerDown={(e) => {
        e.currentTarget.setPointerCapture(e.pointerId);
        const slot = slotAt(e);
        if (slot) onScrub(slot.step.index);
      }}
      onPointerMove={(e) => {
        const slot = slotAt(e);
        setHover(slot);
        if (slot && e.buttons === 1 && slot.step.index !== selected) onScrub(slot.step.index);
      }}
      onPointerLeave={() => setHover(null)}
      onKeyDown={(e) => {
        const delta = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
        const next = slots[position + delta];
        if (delta && next) {
          e.preventDefault();
          onScrub(next.step.index);
        }
      }}
    >
      {from && to && <div className="scrub-window" style={{ left: pct(from.x), width: pct(to.x + to.width - from.x) }} />}
      <Lanes slots={slots} />
      {anomalies.map((index) => {
        const slot = slots.find((s) => s.step.index === index);
        return slot && <div key={index} className="scrub-anomaly" style={{ left: pct(slot.x) }} />;
      })}
      {current && <div className="scrub-cursor" style={{ left: pct(current.x + current.width / 2) }} />}
      {hover && (
        <div className="scrub-tip" style={{ left: `clamp(110px, ${pct(hover.x + hover.width / 2)}, calc(100% - 110px))` }}>
          <span className="truncate">{stepLabel(hover.step, t)}</span>
          <span className="num muted">
            {hover.step.startMs != null && elapsed(hover.step.startMs - startMs)} {t.duration(hover.step.durationMs)}
          </span>
        </div>
      )}
    </div>
  );
}

/** One path per tone, so a session with thousands of steps costs seven DOM nodes. */
const Lanes = memo(function Lanes({ slots }: { slots: ScrubSlot[] }) {
  const paths = useMemo(() => {
    const d = Object.fromEntries(TONES.map((t) => [t, ""])) as Record<ScrubTone, string>;
    for (const s of slots) {
      const lane = s.tone === "message" ? LANE.message : s.step.type === "reasoning" ? LANE.reasoning : LANE.action;
      const w = s.width * 1000;
      const seam = Math.min(1, w * 0.2);
      d[s.tone] += `M${(s.x * 1000).toFixed(2)} ${lane[0]}h${(w - seam).toFixed(2)}v${lane[1]}h${(seam - w).toFixed(2)}z`;
    }
    return d;
  }, [slots]);
  return (
    <svg viewBox="0 0 1000 30" preserveAspectRatio="none" aria-hidden="true">
      {TONES.map((t) => paths[t] && <path key={t} d={paths[t]} data-tone={t} />)}
    </svg>
  );
});

const pct = (x: number) => `${(x * 100).toFixed(3)}%`;

export function findSlot(slots: ScrubSlot[], x: number): ScrubSlot | null {
  let lo = 0;
  let hi = slots.length - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (slots[mid]!.x <= x) lo = mid;
    else hi = mid - 1;
  }
  return slots[lo] ?? null;
}

export function stepLabel(step: Step, t: Messages): string {
  switch (step.type) {
    case "reasoning":
      return step.phase ? t.phase[step.phase] : t.trace.reasoning;
    case "action":
      return actionLabel(step, t);
    case "prompt":
      return t.trace.prompt;
    case "output":
      return t.trace.answer;
    case "state":
      return step.event.kind === "system_or_state" ? step.event.label : t.trace.state;
  }
}
