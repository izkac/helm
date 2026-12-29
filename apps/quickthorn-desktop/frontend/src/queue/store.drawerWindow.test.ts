import { describe, expect, it } from "vitest";

import type { JobInfo, Query, QueryResult } from "../generated/api";
import { createQueueStore } from "./store";

function job(id: number): JobInfo {
  return {
    id,
    verb: "copy",
    state: "Running",
    progress: { items_done: 0, items_total: 0, bytes_done: 0, bytes_total: 0 },
    generation: 1,
    failure_count: 0,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
  };
}

describe("createQueueStore — QueueWindow, bounded pagination per view", () => {
  it("is undefined for a view until the first page lands", () => {
    const store = createQueueStore({
      query: async (): Promise<QueryResult> => ({ Jobs: [] }),
    });
    expect(store.queueWindow("Active")()).toBeUndefined();
    expect(store.queueWindow("History")()).toBeUndefined();
  });

  it("loads the first page for Active", async () => {
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (typeof q === "object" && "QueueWindow" in q) {
          expect(q.QueueWindow).toEqual({ view: "Active", offset: 0, len: 50 });
          return { QueueWindow: { jobs: [job(1), job(2)], total: 2, order_generation: 4 } };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    const result = await store.refreshQueueWindow("Active", 0, 50);
    expect(result.total).toBe(2);
    expect(store.queueWindow("Active")()).toEqual({ jobs: [job(1), job(2)], total: 2 });
    // History is independent — untouched by an Active page load.
    expect(store.queueWindow("History")()).toBeUndefined();
  });

  it("appends a second Active page after the first rather than replacing it", async () => {
    let call = 0;
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (typeof q === "object" && "QueueWindow" in q) {
          call += 1;
          if (call === 1) return { QueueWindow: { jobs: [job(1)], total: 2, order_generation: 1 } };
          return { QueueWindow: { jobs: [job(2)], total: 2, order_generation: 1 } };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    await store.refreshQueueWindow("Active", 0, 1);
    await store.refreshQueueWindow("Active", 1, 1);
    expect(store.queueWindow("Active")()?.jobs.map((j) => j.id)).toEqual([1, 2]);
  });

  it("paginates Active and History independently — a History load does not touch Active's loaded page", async () => {
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (typeof q === "object" && "QueueWindow" in q) {
          if (q.QueueWindow.view === "Active") {
            return { QueueWindow: { jobs: [job(7)], total: 1, order_generation: 1 } };
          }
          return { QueueWindow: { jobs: [job(100)], total: 40, order_generation: 1 } };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    await store.refreshQueueWindow("Active", 0, 50);
    await store.refreshQueueWindow("History", 0, 50);
    expect(store.queueWindow("Active")()).toEqual({ jobs: [job(7)], total: 1 });
    expect(store.queueWindow("History")()).toEqual({ jobs: [job(100)], total: 40 });
  });

  it("a fresh offset-0 reload replaces the loaded page rather than accumulating stale rows", async () => {
    let call = 0;
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (typeof q === "object" && "QueueWindow" in q) {
          call += 1;
          if (call === 1) return { QueueWindow: { jobs: [job(1), job(2)], total: 2, order_generation: 1 } };
          return { QueueWindow: { jobs: [job(1)], total: 1, order_generation: 2 } };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    await store.refreshQueueWindow("Active", 0, 50);
    await store.refreshQueueWindow("Active", 0, 50);
    expect(store.queueWindow("Active")()).toEqual({ jobs: [job(1)], total: 1 });
  });

  it("throws loudly on a query-result mismatch rather than rendering nothing", async () => {
    const store = createQueueStore({
      query: async (): Promise<QueryResult> => ({ Jobs: [] }),
    });
    await expect(store.refreshQueueWindow("Active", 0, 50)).rejects.toThrow();
  });
});

function observation(): import("../generated/api").Observation {
  return {
    generation: 1,
    phase: "Transferring",
    route: { Transfer: { destination: "temp", sources: { count: 1, representative: "a.mp4" } } },
    total: { Known: 100 },
    unit: "Bytes",
    timing: { elapsed: { KnownMs: 1000 }, eta_ms: null, rate_bytes_per_sec: null },
    file_outcomes: { succeeded: 0, skipped: 0, failed: 0, pending: 0, split_known: true },
    current_item: null,
  };
}

describe("onJobUpdated — open drawer windows follow Pause and progress", () => {
  it("while the panel is open, refreshes loaded windows and already-cached TransferDetail only", async () => {
    const asked: Query[] = [];
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        asked.push(q);
        if (q === "Jobs") return { Jobs: [job(7), job(9)] };
        if (typeof q === "object" && "Job" in q) return { Job: job(q.Job.job) };
        if (q === "Undo") return { Undo: { state: "Empty", disabled_reason: "Nothing to undo" } };
        if (typeof q === "object" && "QueueWindow" in q) {
          if (q.QueueWindow.view === "Active") {
            return { QueueWindow: { jobs: [job(7), job(9)], total: 2, order_generation: 1 } };
          }
          return { QueueWindow: { jobs: [job(100)], total: 1, order_generation: 1 } };
        }
        if (typeof q === "object" && "TransferDetail" in q) {
          return { TransferDetail: observation() };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    store.openPanel();
    await store.refreshQueueWindow("Active", 0, 50);
    await store.refreshQueueWindow("History", 0, 50);
    await store.refreshTransferDetail(7);
    asked.length = 0;

    await store.onJobUpdated(7);

    const queueWindows = asked.filter((q) => typeof q === "object" && "QueueWindow" in q);
    const details = asked.filter((q) => typeof q === "object" && "TransferDetail" in q);
    expect(queueWindows.some((q) => typeof q === "object" && "QueueWindow" in q && q.QueueWindow.view === "Active")).toBe(
      true,
    );
    expect(queueWindows.some((q) => typeof q === "object" && "QueueWindow" in q && q.QueueWindow.view === "History")).toBe(
      true,
    );
    // UX audit E5: a one-row initial result must not shrink later refreshes
    // to a one-row page, hiding newly completed jobs behind Load More.
    expect(queueWindows).toContainEqual({ QueueWindow: { view: "History", offset: 0, len: 50 } });
    expect(details).toHaveLength(1);
    expect(details[0]).toEqual({ TransferDetail: { job: 7 } });
  });

  it("does not refresh QueueWindow or TransferDetail while the panel is closed", async () => {
    const asked: Query[] = [];
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        asked.push(q);
        if (q === "Jobs") return { Jobs: [job(7)] };
        if (typeof q === "object" && "Job" in q) return { Job: job(q.Job.job) };
        if (q === "Undo") return { Undo: { state: "Empty", disabled_reason: "Nothing to undo" } };
        if (typeof q === "object" && "QueueWindow" in q) {
          return { QueueWindow: { jobs: [job(7)], total: 1, order_generation: 1 } };
        }
        if (typeof q === "object" && "TransferDetail" in q) {
          return { TransferDetail: observation() };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    await store.refreshQueueWindow("Active", 0, 50);
    await store.refreshTransferDetail(7);
    asked.length = 0;

    await store.onJobUpdated(7);

    expect(asked.some((q) => typeof q === "object" && "QueueWindow" in q)).toBe(false);
    expect(asked.some((q) => typeof q === "object" && "TransferDetail" in q)).toBe(false);
  });
});
