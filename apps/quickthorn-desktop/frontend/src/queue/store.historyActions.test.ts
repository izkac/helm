import { describe, expect, it } from "vitest";

import type { Command, JobInfo, Query, QueryResult, QueueSummary } from "../generated/api";
import { createQueueStore } from "./store";

function job(id: number, partial: Partial<JobInfo> = {}): JobInfo {
  return {
    id,
    verb: "copy",
    state: "CompletedWithErrors",
    progress: { items_done: 3, items_total: 3, bytes_done: 1, bytes_total: 1 },
    generation: 1,
    failure_count: 3,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
    ...partial,
  };
}

function summary(active: number): QueueSummary {
  return {
    active_total: active,
    history_total: 1,
    featured: [],
    order_generation: 1,
    unreviewed_issue_total: 0,
    counts: {
      awaiting_decision: 0,
      cancelled: 0,
      completed: 0,
      completed_with_errors: 1,
      failed: 0,
      paused: 0,
      queued: active,
      running: 0,
    },
  };
}

/** A core whose answers change once a retry was submitted. */
function boundary(reply: (command: Command) => QueryResult | null) {
  const sent: Command[] = [];
  const asked: Query[] = [];
  let submitted = false;
  const retryJob = job(31, { state: "Queued", retry_of: 30, failure_count: 0 });
  const original = () => job(30, submitted ? { retried_as: 31 } : {});
  const query = async (q: Query): Promise<QueryResult> => {
    asked.push(q);
    if (q === "Jobs") return { Jobs: submitted ? [original(), retryJob] : [original()] };
    if (q === "QueueSummary") return { QueueSummary: summary(submitted ? 1 : 0) };
    if (typeof q === "object" && "QueueWindow" in q) {
      const jobs = q.QueueWindow.view === "Active" ? (submitted ? [retryJob] : []) : [original()];
      return { QueueWindow: { jobs, total: jobs.length, order_generation: 1 } };
    }
    throw new Error(`unexpected ${JSON.stringify(q)}`);
  };
  const dispatch = async (command: Command) => {
    sent.push(command);
    const result = reply(command);
    if (result && "RetryFailed" in result && "Submitted" in result.RetryFailed) submitted = true;
    return result;
  };
  return { sent, asked, query, dispatch };
}

describe("createQueueStore — retry failed items", () => {
  it("submits RetryFailed for the job and refreshes the band, Active and History", async () => {
    const core = boundary(() => ({ RetryFailed: { Submitted: { job: 31, covered: 3, total: 3 } } }));
    const store = createQueueStore({ query: core.query, dispatch: core.dispatch });
    store.openPanel();
    await store.refreshQueueWindow("Active", 0, 50);
    await store.refreshQueueWindow("History", 0, 50);

    const outcome = await store.retryFailed(30);

    expect(core.sent).toEqual([{ RetryFailed: { job: 30, dry_run: false } }]);
    expect(outcome).toEqual({ Submitted: { job: 31, covered: 3, total: 3 } });
    expect(store.queueSummary()?.active_total).toBe(1);
    expect(store.queueWindow("Active")()?.jobs.map((j) => j.id)).toEqual([31]);
    expect(store.queueWindow("History")()?.jobs[0]?.retried_as).toBe(31);
  });

  it("returns a refusal without submitting anything else", async () => {
    const core = boundary(() => ({ RetryFailed: { Refused: "DetailsUnavailable" } }));
    const store = createQueueStore({ query: core.query, dispatch: core.dispatch });
    expect(await store.retryFailed(30)).toEqual({ Refused: "DetailsUnavailable" });
    expect(core.sent).toHaveLength(1);
  });

  it("ignores a second retry of the same job while the first is in flight", async () => {
    let release: (() => void) | undefined;
    const sent: Command[] = [];
    const store = createQueueStore({
      query: async (q) => {
        if (q === "Jobs") return { Jobs: [] };
        if (q === "QueueSummary") return { QueueSummary: summary(1) };
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
      dispatch: (command) => {
        sent.push(command);
        return new Promise<QueryResult>((resolve) => {
          release = () => resolve({ RetryFailed: { Submitted: { job: 31, covered: 3, total: 3 } } });
        });
      },
    });
    const first = store.retryFailed(30);
    expect(await store.retryFailed(30)).toBeUndefined();
    release?.();
    await first;
    expect(sent).toHaveLength(1);
    // Once settled, the job can be retried again.
    const again = store.retryFailed(30);
    release?.();
    await again;
    expect(sent).toHaveLength(2);
  });

  it("reloads a deep History window in pages core accepts, keeping its depth and order", async () => {
    // Core refuses a QueueWindow longer than 128, as `Query::QueueWindow` does.
    const historyIds = Array.from({ length: 200 }, (_, i) => i + 1);
    const historyAsks: { offset: number; len: number }[] = [];
    let submitted = false;
    const store = createQueueStore({
      query: async (q) => {
        if (q === "Jobs") return { Jobs: [] };
        if (q === "QueueSummary") return { QueueSummary: summary(submitted ? 1 : 0) };
        if (typeof q === "object" && "QueueWindow" in q) {
          const { view, offset, len } = q.QueueWindow;
          if (len > 128) throw new Error(`len ${len} exceeds 128`);
          if (view === "Active") return { QueueWindow: { jobs: [], total: 0, order_generation: 1 } };
          historyAsks.push({ offset, len });
          const jobs = historyIds.slice(offset, offset + len).map((id) => job(id, id === 30 && submitted ? { retried_as: 201 } : {}));
          return { QueueWindow: { jobs, total: historyIds.length, order_generation: 1 } };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
      dispatch: async () => {
        submitted = true;
        return { RetryFailed: { Submitted: { job: 201, covered: 3, total: 3 } } };
      },
    });
    store.openPanel();
    for (const offset of [0, 50, 100]) await store.refreshQueueWindow("History", offset, 50);
    historyAsks.length = 0;

    await store.retryFailed(30);

    expect(historyAsks.length).toBeGreaterThan(0);
    expect(historyAsks.every((ask) => ask.len <= 128)).toBe(true);
    const history = store.queueWindow("History")();
    expect(history?.jobs.map((j) => j.id)).toEqual(historyIds.slice(0, 150));
    expect(history?.jobs[29]?.retried_as).toBe(201);
  });

  it("refreshes a deep History window after a job update in pages core accepts", async () => {
    const historyIds = Array.from({ length: 200 }, (_, i) => i + 1);
    const historyAsks: { offset: number; len: number }[] = [];
    const store = createQueueStore({
      query: async (q) => {
        if (q === "Jobs") return { Jobs: [] };
        if (q === "Undo") return { Undo: {} as never };
        if (typeof q === "object" && "Job" in q) return { Job: job(q.Job.job) };
        if (typeof q === "object" && "QueueWindow" in q) {
          const { view, offset, len } = q.QueueWindow;
          if (len > 128) throw new Error(`len ${len} exceeds 128`);
          if (view === "Active") return { QueueWindow: { jobs: [], total: 0, order_generation: 1 } };
          historyAsks.push({ offset, len });
          const jobs = historyIds.slice(offset, offset + len).map((id) => job(id));
          return { QueueWindow: { jobs, total: historyIds.length, order_generation: 1 } };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });
    store.openPanel();
    for (const offset of [0, 50, 100]) await store.refreshQueueWindow("History", offset, 50);
    historyAsks.length = 0;

    await store.onJobUpdated(30);

    expect(historyAsks.length).toBeGreaterThan(0);
    expect(historyAsks.every((ask) => ask.len <= 128)).toBe(true);
    expect(store.queueWindow("History")()?.jobs.map((j) => j.id)).toEqual(historyIds.slice(0, 150));
  });

  it("rejects an answer that is not a retry outcome", async () => {
    const store = createQueueStore({ query: async () => ({ Jobs: [] }), dispatch: async () => null });
    await expect(store.retryFailed(30)).rejects.toThrow(/RetryFailed/);
  });
});

describe("createQueueStore — show a job's source or destination", () => {
  it("sends RevealJobPath for the job and side, letting core pick the pane, and returns what core showed", async () => {
    const sent: Command[] = [];
    const store = createQueueStore({
      query: async () => ({ Jobs: [] }),
      dispatch: async (command) => {
        sent.push(command);
        return { Revealed: { folder: "/E/Backup", item: "/E/Backup/Lisbon", missing: null } };
      },
    });
    const shown = await store.revealJobPath(30, "destination");
    expect(sent).toEqual([{ RevealJobPath: { job: 30, which: "destination", pane: null } }]);
    expect(shown).toEqual({ folder: "/E/Backup", item: "/E/Backup/Lisbon", missing: null });
  });

  it("rejects an answer that is not Revealed", async () => {
    const store = createQueueStore({ query: async () => ({ Jobs: [] }), dispatch: async () => null });
    await expect(store.revealJobPath(30, "source")).rejects.toThrow(/Revealed/);
  });
});
