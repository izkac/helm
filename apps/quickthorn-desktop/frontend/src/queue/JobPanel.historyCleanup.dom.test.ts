/** @vitest-environment jsdom */
import { createComponent, createRoot } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { Command, JobInfo, Query, QueryResult, QueueSummary } from "../generated/api";
import { JobPanel } from "./JobPanel";
import { createQueueStore } from "./store";

let dispose: (() => void) | undefined;

afterEach(() => {
  dispose?.();
  dispose = undefined;
  document.body.replaceChildren();
});

function job(id: number, state: JobInfo["state"] = "Completed", failureCount = 0): JobInfo {
  return {
    id,
    verb: "Trash",
    state,
    progress: { items_done: 1, items_total: 1, bytes_done: 0, bytes_total: 0 },
    failure_count: failureCount,
    skipped: 0,
    awaiting_resume: false,
    parked_on: null,
    generation: 1,
    finish_time: null,
  };
}

function summary(historyTotal: number, unreviewed = 0): QueueSummary {
  return {
    active_total: 0,
    history_total: historyTotal,
    unreviewed_issue_total: unreviewed,
    featured: [],
    counts: {
      running: 0,
      queued: 0,
      paused: 0,
      awaiting_decision: 0,
      completed: Math.max(0, historyTotal - unreviewed),
      completed_with_errors: unreviewed,
      failed: 0,
      cancelled: 0,
    },
    order_generation: 1,
  };
}

describe("JobPanel history cleanup UX", () => {
  it("clears history immediately when there are no unreviewed errors, and dismisses one row via button or Delete", () => {
    const onClearHistory = vi.fn();
    const onDismissHistoryJob = vi.fn();
    const rows = [job(11), job(10)];

    dispose = render(
      () =>
        createComponent(JobPanel, {
          open: true,
          jobs: rows,
          queueSummary: summary(2, 0),
          activeWindow: { jobs: [], total: 0, order_generation: 1 },
          historyWindow: { jobs: rows, total: 2, order_generation: 1 },
          remainingParked: 0,
          errorsFor: () => undefined,
          observation: () => undefined,
          onNeedTransferDetail: () => {},
          pendingActions: {},
          onAction: () => {},
          onLoadWindow: () => {},
          onOpenDetails: () => {},
          onClose: () => {},
          onClearHistory,
          onDismissHistoryJob,
          undo: undefined,
          onUndo: () => {},
        }),
      document.body,
    );

    const clearBtn = document.querySelector<HTMLButtonElement>('[data-testid="clear-history"]');
    expect(clearBtn).not.toBeNull();
    clearBtn!.click();
    expect(onClearHistory).toHaveBeenCalledTimes(1);

    const dismissBtn = document.querySelector<HTMLButtonElement>('[data-action="dismiss"]');
    expect(dismissBtn).not.toBeNull();
    dismissBtn!.click();
    expect(onDismissHistoryJob).toHaveBeenCalledWith(11);

    const secondRow = document.querySelectorAll<HTMLElement>(".job-panel__row")[1]!;
    secondRow.dispatchEvent(new KeyboardEvent("keydown", { key: "Delete", bubbles: true, cancelable: true }));
    expect(onDismissHistoryJob).toHaveBeenCalledWith(10);
  });

  it("requires inline confirmation when unreviewed errors exist, and Escape cancels the confirmation before closing the drawer", () => {
    const onClearHistory = vi.fn();
    const onClose = vi.fn();
    const rows = [job(12, "CompletedWithErrors", 2)];

    dispose = render(
      () =>
        createComponent(JobPanel, {
          open: true,
          jobs: rows,
          queueSummary: summary(1, 1),
          activeWindow: { jobs: [], total: 0, order_generation: 1 },
          historyWindow: { jobs: rows, total: 1, order_generation: 1 },
          remainingParked: 0,
          errorsFor: () => undefined,
          observation: () => undefined,
          onNeedTransferDetail: () => {},
          pendingActions: {},
          onAction: () => {},
          onLoadWindow: () => {},
          onOpenDetails: () => {},
          onClose,
          onClearHistory,
          onDismissHistoryJob: () => {},
          undo: undefined,
          onUndo: () => {},
        }),
      document.body,
    );

    const clearBtn = document.querySelector<HTMLButtonElement>('[data-testid="clear-history"]')!;
    clearBtn.click();
    expect(onClearHistory).not.toHaveBeenCalled();
    expect(document.querySelector('[data-testid="confirm-clear-history"]')).not.toBeNull();

    // First Escape cancels inline confirmation without closing the drawer.
    const panel = document.getElementById("job-panel")!;
    panel.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    expect(onClose).not.toHaveBeenCalled();
    expect(document.querySelector('[data-testid="confirm-clear-history"]')).toBeNull();

    // Re-open confirmation and click Clear all.
    document.querySelector<HTMLButtonElement>('[data-testid="clear-history"]')!.click();
    document.querySelector<HTMLButtonElement>('[data-testid="confirm-clear-history"]')!.click();
    expect(onClearHistory).toHaveBeenCalledTimes(1);
  });
});

describe("createQueueStore history cleanup", () => {
  it("dispatches ClearHistory and DismissHistoryJob, evicts caches, closes open details, and refreshes windows", async () => {
    const dispatched: Command[] = [];
    const liveJobs = new Map<number, JobInfo>([
      [1, job(1, "Completed")],
      [2, job(2, "CompletedWithErrors", 1)],
    ]);

    const query = vi.fn(async (q: Query): Promise<QueryResult> => {
      if (q === "Jobs") return { Jobs: [...liveJobs.values()] };
      if (q === "QueueSummary") {
        const unreviewed = [...liveJobs.values()].filter((j) => j.failure_count > 0).length;
        return { QueueSummary: summary(liveJobs.size, unreviewed) };
      }
      if (typeof q === "object" && "QueueWindow" in q) {
        return {
          QueueWindow: {
            jobs: q.QueueWindow.view === "History" ? [...liveJobs.values()] : [],
            total: q.QueueWindow.view === "History" ? liveJobs.size : 0,
            order_generation: 2,
          },
        };
      }
      if (typeof q === "object" && "TransferDetail" in q) {
        return {
          TransferDetail: {
            phase: "Transferring",
            route: { Remove: { targets: { representative: "/tmp/a.txt", count: 1 } } },
            unit: "Items",
            total: { Known: 1 },
            timing: { elapsed: "Unavailable", rate_bytes_per_sec: null, eta_ms: null },
            current_item: null,
            file_outcomes: { succeeded: 1, skipped: 0, failed: 0, pending: 0, split_known: true },
            generation: 1,
          },
        };
      }
      if (typeof q === "object" && "FileOutcomeWindow" in q) {
        return {
          FileOutcomeWindow: {
            total: 1,
            retained_from: 0,
            generation: 1,
            rows: [],
          },
        };
      }
      throw new Error(`unexpected query: ${JSON.stringify(q)}`);
    });

    const dispatch = vi.fn(async (cmd: Command) => {
      dispatched.push(cmd);
      if (cmd === "ClearHistory") {
        liveJobs.clear();
      } else if (typeof cmd === "object" && "DismissHistoryJob" in cmd) {
        liveJobs.delete(cmd.DismissHistoryJob.job);
      }
      return null;
    });

    await createRoot(async (cleanup) => {
      dispose = cleanup;
      const store = createQueueStore({ query, dispatch });
      store.openPanel();
      await store.refreshQueueWindow("History", 0, 25);
      store.openDetails(1);
      expect(store.detailsJobId()).toBe(1);

      await store.dismissHistoryJob(1);
      expect(dispatched).toEqual([{ DismissHistoryJob: { job: 1 } }]);
      expect(store.detailsJobId()).toBeUndefined();
      expect(store.queueWindow("History")()?.jobs.map((j) => j.id)).toEqual([2]);

      await store.clearHistory();
      expect(dispatched).toEqual([{ DismissHistoryJob: { job: 1 } }, "ClearHistory"]);
      expect(store.queueWindow("History")()?.jobs).toEqual([]);
      expect(store.queueSummary()?.history_total).toBe(0);
    });
  });
});
