import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SessionDetail, StratumApi } from "../api";
import { createMockApi } from "../api/mock";
import { App } from "../App";
import { ApiContext } from "../lib/api-context";
import { buildDigest } from "../lib/digest";

const CODEX = "codex:019a7c42-5be1-7d03-9f10-c6e2d18ba8f2";
const LOOP = "pi:2026-12-28T21-14-09_b7d1";
const LIVE = "opencode:ses_71c0e2f4aa";
const SWE = "mini_swe_agent:astropy__astropy-14182";

let api: StratumApi;
beforeEach(() => {
  api = createMockApi({ live: false });
  localStorage.setItem("stratum.inspector", "true");
});
afterEach(() => {
  // Unmount first: a playing summary still needs the speech engine to stop.
  cleanup();
  vi.restoreAllMocks();
  Reflect.deleteProperty(window, "speechSynthesis");
  Reflect.deleteProperty(window, "SpeechSynthesisUtterance");
});

const start = (hash: string) => {
  location.hash = hash;
  const view = render(
    <ApiContext value={api}>
      <App />
    </ApiContext>,
  );
  return { user: userEvent.setup(), ...view };
};
const trajectory = (id: string, query = "") => `#/trajectory/${encodeURIComponent(id)}${query}`;

describe("buildDigest", () => {
  const digest = async (id: string, patch: (d: SessionDetail) => void = () => {}) => {
    const detail = await api.getSessionDetail(id);
    patch(detail);
    return buildDigest(detail);
  };

  it("covers the task, the pivot, delegated work, failures and the outcome", async () => {
    expect(await digest(CODEX)).toBe(
      "Codex worked for 4 minutes on “Fix dropped records when a zstd log gains a second frame”. " +
        "Its reasoning went mostly into checking results and getting oriented, and it changed course once: “The review is right, and my test could not have caught it: I only read once from offset 0”. " +
        "It delegated 2 tasks to Claude Code and DeepSeek Harness. " +
        "1 tool call failed along the way. " +
        "The run finished, and its last message was “Live zstd sessions update again. The reader stopped after the first frame; it now reads every complete frame and resumes at the exact boundary”.",
    );
  });

  it("reports the anomaly instead of a failure count", async () => {
    const text = await digest(LOOP);
    expect(text).toContain("The same command failed 4 times in a row.");
    expect(text).not.toContain("tool calls failed");
    expect(text).toMatch(/The run failed\.$/);
  });

  it("states grading, and that a live run has not ended", async () => {
    expect(await digest(SWE)).toContain("The run passed grading, and its last message was “ascii.rst now accepts header_rows for writing and reading”.");
    expect(await digest(LIVE)).toMatch(/has been working for .* The run is still running\.$/);
  });

  it("stays at three sentences when the log holds almost nothing", async () => {
    const text = await digest(CODEX, (d) => {
      d.events = [];
      d.lineage = { ...d.lineage, sessions: [], edges: [] };
      Object.assign(d.summary, { duration_ms: null, error_count: 0, status: "unknown" });
    });
    expect(text).toBe(
      "Codex worked on “Fix dropped records when a zstd log gains a second frame”. The log contains no reasoning. The log does not say how it ended.",
    );
  });

  it("quotes prose, not Markdown headings or code, and shortens long sentences", async () => {
    const say = (content: string) =>
      digest(CODEX, (d) => {
        d.events = d.events.filter((e) => e.kind === "assistant_output").map((e) => ({ ...e, content }));
      });
    expect(await say("## Result\n\n```sh\nls\n```\n**Done** with `x`. More.")).toMatch(/“Done with x\. More”\.$/);
    expect(await say(`${"word ".repeat(100)}end.`)).toMatch(/word…”\.$/);
  });
});

describe("summary", () => {
  const fakeSpeech = () => {
    const synth = { speak: vi.fn<(u: { text: string; onend?: () => void; onerror?: () => void }) => void>(), cancel: vi.fn() };
    Object.defineProperty(window, "speechSynthesis", { configurable: true, value: synth });
    Object.defineProperty(window, "SpeechSynthesisUtterance", {
      configurable: true,
      value: class {
        constructor(readonly text: string) {}
      },
    });
    return synth;
  };

  it("has no Listen button without a speech engine", async () => {
    start(trajectory(CODEX));
    expect(await screen.findByText(/^Codex worked for/)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Listen" })).toBeNull();
  });

  it("prefers the backend's digest and speech", async () => {
    const synth = fakeSpeech();
    const load = api.getSessionDetail;
    vi.spyOn(api, "getSessionDetail").mockImplementation(async (id) => {
      const d = await load(id);
      return { ...d, insights: { ...d.insights, digest: "Written digest.", speech: "Spoken digest." } };
    });
    const { user } = start(trajectory(CODEX));
    expect(await screen.findByText("Written digest.")).toBeTruthy();
    await user.click(screen.getByRole("button", { name: "Listen" }));
    expect(synth.speak.mock.calls[0]![0].text).toBe("Spoken digest.");
  });

  it("plays, stops, and ignores the late end of a stopped utterance", async () => {
    const synth = fakeSpeech();
    const { user } = start(trajectory(CODEX));
    await user.click(await screen.findByRole("button", { name: "Listen" }));
    expect(synth.speak.mock.calls[0]![0].text).toMatch(/^Codex worked for/);
    await user.click(screen.getByRole("button", { name: "Stop" }));
    expect(synth.cancel).toHaveBeenCalledTimes(1);

    await user.click(screen.getByRole("button", { name: "Listen" }));
    act(() => synth.speak.mock.calls[0]![0].onend!());
    expect(screen.getByRole("button", { name: "Stop" })).toBeTruthy();
    act(() => synth.speak.mock.calls[1]![0].onend!());
    expect(screen.getByRole("button", { name: "Listen" })).toBeTruthy();
  });

  it("cancels the engine once on an error, even if cancelling raises another", async () => {
    const synth = fakeSpeech();
    const { user } = start(trajectory(CODEX));
    await user.click(await screen.findByRole("button", { name: "Listen" }));
    const failed = synth.speak.mock.calls[0]![0];
    synth.cancel.mockImplementation(() => failed.onerror!());
    act(() => failed.onerror!());
    expect(synth.cancel).toHaveBeenCalledTimes(1);

    await user.click(screen.getByRole("button", { name: "Listen" }));
    act(() => failed.onerror!());
    expect(synth.cancel).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Stop" })).toBeTruthy();
  });

  it("goes quiet when another trajectory opens, and when it unmounts", async () => {
    const synth = fakeSpeech();
    const { user, unmount } = start(trajectory(CODEX));
    await user.click(await screen.findByRole("button", { name: "Listen" }));
    await user.keyboard("]");
    await screen.findByText(/^Claude Code worked for/);
    expect(synth.cancel).toHaveBeenCalledTimes(1);
    await user.click(screen.getByRole("button", { name: "Listen" }));
    unmount();
    expect(synth.cancel).toHaveBeenCalledTimes(2);
  });
});

describe("drilldown", () => {
  const search = () => screen.getByRole<HTMLInputElement>("textbox", { name: "Search trajectories" });
  const errors = () => within(screen.getByRole("region", { name: "Trajectories" })).getByRole("button", { name: "Errors" });
  const pressed = (el: HTMLElement) => el.getAttribute("aria-pressed");

  it("jumps from a warning to its step, past the active filter and from the lineage view", async () => {
    const { event_index } = (await api.getSessionDetail(LOOP)).insights.anomalies[0]!;
    for (const hash of [trajectory(LOOP, "?show=reasoning"), `#/lineage/${encodeURIComponent(LOOP)}`]) {
      const { user, unmount } = start(hash);
      const inspector = await screen.findByRole("complementary", { name: "Inspector" });
      await user.click(within(inspector).getByRole("button", { name: /The same command failed 4 times/ }));
      expect(location.hash).toContain("#/trajectory/");
      expect(location.hash).toContain(`step=${event_index}`);
      await waitFor(() => expect(document.querySelector("[data-selected]")?.closest("[data-step]")?.getAttribute("data-step")).toBe(String(event_index)));
      unmount();
    }
  });

  it("opens a trajectory from a cluster", async () => {
    const { clusters } = await api.getCohortAnalytics({ only_roots: true });
    const { label, session_ids } = clusters[0]!;
    const { user } = start("#/cohort");
    await user.click(await screen.findByRole("button", { name: new RegExp(`^${label}`) }));
    const members = document.querySelectorAll<HTMLElement>(".cluster-members .row-link");
    await user.click(members[0]!);
    expect(location.hash).toBe(trajectory(session_ids[0]!));
  });

  it("filters by exact model independently of search and toggles it off", async () => {
    localStorage.setItem("stratum.list", "false");
    const list = vi.spyOn(api, "listSessions");
    const { user } = start("#/cohort");
    await user.click(await screen.findByRole("button", { name: /^deepseek-v4/ }));
    expect(search().value).toBe("");
    await waitFor(() => expect(list.mock.lastCall?.[0].model).toBe("deepseek-v4"));
    expect(list.mock.lastCall?.[0].query).toBeUndefined();
    expect(screen.getByRole("button", { name: "Clear model filter deepseek-v4" })).toBeTruthy();
    const row = await screen.findByRole("button", { name: /^deepseek-v4/, pressed: true });
    await user.click(row);
    await waitFor(() => expect(list.mock.lastCall?.[0].model).toBeUndefined());
  });

  it("lists trajectories with errors for a tool or a failure warning only", async () => {
    const load = api.getCohortAnalytics;
    vi.spyOn(api, "getCohortAnalytics").mockImplementation(async (f) => ({ ...(await load(f)), anomaly_counts: { loop_detected: 3, unverified_edit: 2 } }));
    const { user } = start("#/cohort");
    await user.click(await screen.findByRole("button", { name: /^exec_command/ }));
    expect([search().value, pressed(errors())]).toEqual(["exec_command", "true"]);
    await user.click(await screen.findByRole("button", { name: /^exec_command/, pressed: true }));
    expect([search().value, pressed(errors())]).toEqual(["", "false"]);

    await user.click(await screen.findByRole("button", { name: /^Loop detected/ }));
    expect(pressed(errors())).toBe("true");
    expect(screen.getByText("Unverified edit").closest("button")).toBeNull();
  });
});

describe("restricted environments", () => {
  it("switches themes when storage is blocked", async () => {
    vi.spyOn(window, "localStorage", "get").mockImplementation(() => {
      throw new DOMException("denied", "SecurityError");
    });
    const { user } = start(trajectory(CODEX));
    await screen.findByRole("heading", { level: 1 });
    expect(document.documentElement.dataset.theme).toBe("light");
    const appearance = within(screen.getByRole("group", { name: "Appearance" }));
    await user.click(appearance.getByRole("button", { name: "Dark" }));
    expect(document.documentElement.dataset.theme).toBe("dark");
    await user.click(appearance.getByRole("button", { name: "Light" }));
    expect(document.documentElement.dataset.theme).toBe("light");
  });

  it("fills in the sample dataset once, next to paths already entered", async () => {
    const importDataset = vi.spyOn(api, "importDataset");
    const { user } = start(trajectory(CODEX));
    await screen.findByRole("heading", { level: 1 });
    await user.click(screen.getByRole("button", { name: /import/i }));
    const files = screen.getByRole("textbox", { name: "Files" });
    await user.type(files, "/tmp/a.jsonl");
    await user.click(screen.getByRole("button", { name: "Use sample dataset" }));
    await user.click(screen.getByRole("button", { name: "Use sample dataset" }));
    await user.click(screen.getByRole("button", { name: "Import dataset" }));
    expect(importDataset).toHaveBeenCalledWith(["/tmp/a.jsonl", "fixtures/hf/sample_swe_traces.jsonl"], undefined);
  });
});
