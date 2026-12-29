import type { HarnessKind } from "../api";
import { HARNESS_LABEL } from "../lib/format";
import { BRAND_MARKS } from "./brandMarks";

export function HarnessMark({ harness, size = 16 }: { harness: HarnessKind; size?: number }) {
  const { viewBox, art } = BRAND_MARKS[harness];
  return (
    <svg className="mark" width={size} height={size} viewBox={viewBox} role="img" aria-label={HARNESS_LABEL[harness]}>
      {art}
    </svg>
  );
}
