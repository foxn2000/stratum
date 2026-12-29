import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { createMockApi } from "../api/mock";
import { Scrubber } from "../components/Scrubber";
import { buildTrajectory, type Step } from "../lib/episodes";

const { steps } = buildTrajectory(
  await createMockApi({ live: false }).getSessionDetail("codex:019a7c42-5be1-7d03-9f10-c6e2d18ba8f2"),
);

function slider(of: Step[], selected: number | null) {
  render(<Scrubber steps={of} startMs={0} selected={selected} visible={null} anomalies={[]} onScrub={() => {}} />);
  const el = screen.getByRole("slider", { name: "Timeline" });
  const [min, now, max] = ["valuemin", "valuenow", "valuemax"].map((a) => Number(el.getAttribute(`aria-${a}`)));
  return { el, range: [min, now, max], text: el.getAttribute("aria-valuetext") };
}

describe("Scrubber slider state", () => {
  it("is disabled and out of the tab order without steps", () => {
    const { el, range, text } = slider([], null);
    expect(range).toEqual([0, 0, 0]);
    expect(text).toBe("No steps");
    expect(el.getAttribute("aria-disabled")).toBe("true");
    expect(el.tabIndex).toBe(-1);
  });

  it("keeps the value in range when nothing is selected", () => {
    const { el, range, text } = slider(steps, null);
    expect(range).toEqual([0, 0, steps.length]);
    expect(text).toBe("Nothing selected");
    expect(el.hasAttribute("aria-disabled")).toBe(false);
    expect(el.tabIndex).toBe(0);
  });

  it("reports the position of the selected step", () => {
    const { range, text } = slider(steps, steps.at(-1)!.index);
    expect(range).toEqual([0, steps.length, steps.length]);
    expect(text).not.toBe("Nothing selected");
  });
});
