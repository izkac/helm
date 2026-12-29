import { describe, expect, it } from "vitest";

import type { JobInfo, Observation, Query, QueryResult, QueueSummary } from "../generated/api";
import { createQueueStore } from "./store";

function job(id: number, state: JobInfo["state"] = "Running"): JobInfo {
  return {
    id,
    verb: "copy",
    state,
    progress: { items_done: 1, items_total: 4, bytes_done: 10, bytes_total: 40 },
    generation: 1,
    failure_count: 0,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
  };
}

function summary(partial: Partial<QueueSummary> = {}): QueueSummary {
  return {
    counts: {
      queued: 0,
      running: 1,
      paused: 0,
      awaiting_decision: 0,
      completed: 0,
      completed_with_errors: 0,
      failed: 0,
      cancelled: 0,
    },
    active_total: 1,
    history_total: 0,
    featured: [7],
    unreviewed_issue_total: 0,
    order_generation: 3,
    ...partial,
  };
}

function observation(partial: Partial<Observation> = {}): Observation {
  return {
    generation: 1,
    phase: "Transferring",
    route: { Transfer: { destination: "temp", sources: { count: 1, representative: "a.mp4" } } },
    total: { Known: 100 },
    unit: "Bytes",
    timing: { elapsed: { KnownMs: 1000 }, eta_ms: null, rate_bytes_per_sec: null },
    file_outcomes: { succeeded: 0, skipped: 0, failed: 0, pending: 0, split_known: true },
    current_item: null,
    ...partial,
  };
}

describe("createQueueStore — QueueSummary", () => {
  it("is undefined until the first query lands, then holds the authoritative digest", async () => {
    const wanted = summary();
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (q === "QueueSummary") return { QueueSummary: wanted };
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    expect(store.queueSummary()).toBeUndefined();
    const result = await store.refreshQueueSummary();
    expect(result).toEqual(wanted);
    expect(store.queueSummary()).toEqual(wanted);
  });

  it("throws loudly on a query-result mismatch rather than rendering nothing", async () => {
    const store = createQueueStore({
      query: async (): Promise<QueryResult> => ({ Jobs: [] }),
    });
    await expect(store.refreshQueueSummary()).rejects.toThrow();
  });
});

describe("createQueueStore — TransferDetail (Observation), bounded per job", () => {
  it("is undefined for a job until fetched, then holds that job's Observation only", async () => {
    const obsFor7 = observation({ current_item: { path: "/x/reel.mov", total: "Unknown", transferred: "Unknown" } });
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (typeof q === "object" && "TransferDetail" in q) {
          expect(q.TransferDetail.job).toBe(7);
          return { TransferDetail: obsFor7 };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    expect(store.transferDetail(7)()).toBeUndefined();
    const result = await store.refreshTransferDetail(7);
    expect(result).toEqual(obsFor7);
    expect(store.transferDetail(7)()).toEqual(obsFor7);
    // A different, never-fetched job stays undefined — no cross-job bleed.
    expect(store.transferDetail(9)()).toBeUndefined();
  });

  it("throws loudly on a query-result mismatch", async () => {
    const store = createQueueStore({
      query: async (): Promise<QueryResult> => ({ Jobs: [] }),
    });
    await expect(store.refreshTransferDetail(7)).rejects.toThrow();
  });

  it("serves the waiting provider-retry ref verbatim — the band/details read the wait from here, never from an event payload", async () => {
    const waiting = { attempt_id: 41, generation: 3, stage: "waiting" as const, next_retry_in_ms: 8000 };
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (typeof q === "object" && "TransferDetail" in q) {
          return { TransferDetail: observation({ waiting }) };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    await store.refreshTransferDetail(7);
    expect(store.transferDetail(7)()?.waiting).toEqual(waiting);
  });
});

describe("createQueueStore — command pending/refusal feedback", () => {
  it("marks the addressed job pending as soon as runJobAction dispatches, before any reply", async () => {
    let resolveDispatch: (() => void) | undefined;
    const pendingDispatch = new Promise<void>((resolve) => {
      resolveDispatch = resolve;
    });
    const store = createQueueStore({
      query: async (): Promise<QueryResult> => ({ Jobs: [] }),
      dispatch: async () => {
        await pendingDispatch;
        return null;
      },
    });

    const actionPromise = store.runJobAction(job(12, "Running"), "pause");
    // Dispatch has not resolved yet — pending must already be visible.
    expect(store.pendingActions()[12]).toEqual({ action: "pause" });

    resolveDispatch?.();
    await actionPromise;
  });

  it("never marks pending for a UI-only action with no wire command", async () => {
    const store = createQueueStore({
      query: async (): Promise<QueryResult> => ({ Jobs: [] }),
      dispatch: async () => null,
    });

    await store.runJobAction(job(13, "AwaitingDecision"), "reopenConflict");
    expect(store.pendingActions()[13]).toBeUndefined();
  });

  it("onJobUpdated clears a plain pending entry for that job once authoritative state lands", async () => {
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (q === "Jobs") return { Jobs: [job(14, "Paused")] };
        if (typeof q === "object" && "Job" in q) return { Job: job(14, "Paused") };
        if (q === "Undo") return { Undo: { state: "Empty", disabled_reason: "Nothing to undo" } };
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
      dispatch: async () => null,
    });

    await store.runJobAction(job(14, "Running"), "pause");
    expect(store.pendingActions()[14]).toEqual({ action: "pause" });

    await store.onJobUpdated(14);
    expect(store.pendingActions()[14]).toBeUndefined();
  });

  it("records a refusal's error message beside the job and keeps it through the next JobUpdated", async () => {
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (q === "Jobs") return { Jobs: [job(15, "Running")] };
        if (typeof q === "object" && "Job" in q) return { Job: job(15, "Running") };
        if (q === "Undo") return { Undo: { state: "Empty", disabled_reason: "Nothing to undo" } };
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
      dispatch: async () => {
        throw new Error("engine refused: job already cancelled");
      },
    });

    await expect(store.runJobAction(job(15, "Running"), "cancel")).rejects.toThrow();
    expect(store.pendingActions()[15]).toEqual({
      action: "cancel",
      error: "engine refused: job already cancelled",
    });

    // A refusal is a fact worth keeping on screen, not a spinner to clear on
    // the next unrelated authoritative snapshot — it clears only when the
    // user tries the control again.
    await store.onJobUpdated(15);
    expect(store.pendingActions()[15]).toEqual({
      action: "cancel",
      error: "engine refused: job already cancelled",
    });
  });
});
