/** @vitest-environment jsdom */
import { afterEach, describe, expect, it, vi } from "vitest";
import { render } from "solid-js/web";
import type { JobInfo, QueueSummary, UndoInfo } from "../generated/api";
import { ActivityRow } from "./ActivityRow.tsx";
import { appendRate } from "./SpeedHistory";
import { JobPanel } from "./JobPanel";

const summary: QueueSummary = {
  counts: { queued: 0, running: 0, paused: 0, awaiting_decision: 0, completed: 0, completed_with_errors: 1, failed: 0, cancelled: 0 },
  active_total: 0, history_total: 1, featured: [7], unreviewed_issue_total: 1, order_generation: 1,
};
const failed: JobInfo = {
  id: 7, verb: "copy", state: "CompletedWithErrors", generation: 1,
  progress: { items_done: 1, items_total: 2, bytes_done: 1, bytes_total: 2 },
  failure_count: 1, skipped: 0, parked_on: null, awaiting_resume: false,
};
let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); document.body.innerHTML = ""; });
function mount(component: () => ReturnType<typeof ActivityRow>) {
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(component, host);
  return host;
}
const noop = () => undefined;

describe("operations status bar feedback", () => {
  it("makes the retained failure an addressed Review action", () => {
    const onOpenDetails = vi.fn();
    const host = mount(() => ActivityRow({
      queueSummary: summary, jobs: [failed], observation: noop, onNeedTransferDetail: noop,
      pendingActions: {}, panelOpen: false, undo: undefined, onTogglePanel: noop,
      onUndo: noop, onJobAction: noop, onOpenDetails,
    }));
    const review = host.querySelector<HTMLButtonElement>("button.activity-row__issue");
    expect(review?.textContent).toContain("Copy");
    expect(review?.textContent).toContain("Finished with 1 error");
    expect(review?.textContent).toContain("Review");
    review?.click();
    expect(onOpenDetails).toHaveBeenCalledWith(7);
  });

  it.each([false, true])("keeps Undo availability honest (ready=%s)", (ready) => {
    const onUndo = vi.fn();
    const undo: UndoInfo = { state: ready ? "Ready" : "Empty", operation_label: "copy", disabled_reason: null };
    const host = mount(() => ActivityRow({
      queueSummary: summary, jobs: [failed], observation: noop, onNeedTransferDetail: noop,
      pendingActions: {}, panelOpen: false, undo, onTogglePanel: noop,
      onUndo, onJobAction: noop, onOpenDetails: noop,
    }));
    const button = host.querySelector<HTMLButtonElement>('[data-testid="global-undo"]')!;
    button.click();
    expect(onUndo).toHaveBeenCalledTimes(ready ? 1 : 0);
    expect(button.getAttribute("aria-disabled")).toBe(String(!ready));
  });

  it.each([[0, "History"], [1, "Active"]] as const)("opens the matching drawer view with %s active jobs", async (active, view) => {
    const host = mount(() => JobPanel({
      open: true, jobs: [], queueSummary: { ...summary, active_total: active },
      activeWindow: undefined, historyWindow: undefined, remainingParked: 0,
      errorsFor: noop, observation: noop, onNeedTransferDetail: noop, pendingActions: {},
      onAction: noop, onLoadWindow: noop, onOpenDetails: noop, onClose: noop, undo: undefined, onUndo: noop,
    }));
    await Promise.resolve();
    expect(host.querySelector('[role="tab"][aria-selected="true"]')?.textContent).toContain(view);
  });
});

it("sizes one active job to its content and exposes bulk queue controls", async () => {
  const running: JobInfo = { ...failed, state: "Running", failure_count: 0 };
  const host = mount(() => JobPanel({
    open: true, jobs: [running], queueSummary: { ...summary, active_total: 1, counts: { ...summary.counts, running: 1 } },
    activeWindow: { jobs: [running], total: 1 }, historyWindow: undefined,
    remainingParked: 0, errorsFor: noop, observation: noop, onNeedTransferDetail: noop, pendingActions: {},
    onAction: noop, onLoadWindow: noop, onOpenDetails: noop, onClose: noop, undo: undefined, onUndo: noop,
    onQueueCommand: async () => {},
  }));
  await Promise.resolve();
  expect(parseInt(host.querySelector<HTMLElement>("#job-panel")!.style.height)).toBeLessThan(230);
  expect(host.textContent).toContain("Pause all");
});

it("bounds the speed chart by elapsed seconds and replaces duplicate samples", () => {
  let samples: ReturnType<typeof appendRate> = [];
  for (let second = 0; second < 125; second++) samples = appendRate(samples, second, 100);
  samples = appendRate(samples, 124, 456);
  expect(samples).toHaveLength(60);
  expect(samples[0]?.second).toBe(65);
  expect(samples.at(-1)?.rate).toBe(456);
});

it("addresses a keyboard reorder by job identity and never offers to move a recovery", async () => {
  const commands = vi.fn(async () => {});
  const jobs: JobInfo[] = [1, 2, 3].map(id => ({
    ...failed, id, state: "Queued", failure_count: 0, awaiting_resume: id === 1,
  }));
  const host = mount(() => JobPanel({
    open: true, jobs, queueSummary: { ...summary, active_total: 3 },
    activeWindow: { jobs, total: jobs.length }, historyWindow: undefined,
    remainingParked: 0, errorsFor: noop, observation: noop, onNeedTransferDetail: noop, pendingActions: {},
    onAction: noop, onLoadWindow: noop, onOpenDetails: noop, onClose: noop, undo: undefined, onUndo: noop,
    onQueueCommand: commands,
  }));
  await Promise.resolve();
  const grips = host.querySelectorAll<HTMLButtonElement>(".job-panel__grip");
  expect(grips).toHaveLength(2);
  grips[1]!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", altKey: true, bubbles: true }));
  expect(commands).toHaveBeenCalledWith({ MoveQueuedJob: { job: 3, target: 2 } });
});
