import { describe, expect, it } from "vitest";

import type { HistoryCounts, JobInfo, Query, QueryResult, QueueWindow } from "../generated/api";
import { DEFAULT_FILTER } from "./historyFilter";
import { createQueueStore } from "./store";

function job(id: number): JobInfo {
  return {
    id,
    verb: "copy",
    state: "Completed",
    progress: { items_done: 1, items_total: 1, bytes_done: 1, bytes_total: 1 },
    generation: 1,
    failure_count: 0,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
  };
}

function page(ids: number[], total: number, counts?: HistoryCounts): QueueWindow {
  return { jobs: ids.map(job), total, order_generation: 1, ...(counts ? { counts } : {}) };
}

type WindowQuery = Extract<Query, { QueueWindow: unknown }>["QueueWindow"];

/** A query boundary whose QueueWindow replies the test releases one by one. */
function controlledBoundary() {
  const asked: WindowQuery[] = [];
  const pending: { query: WindowQuery; reply: (window: QueueWindow) => void }[] = [];
  const query = async (q: Query): Promise<QueryResult> => {
    if (q === "Jobs") return { Jobs: [] };
    if (q === "Undo") return { Undo: { state: "Empty", disabled_reason: "Nothing to undo" } };
    if (q === "QueueSummary") {
      return {
        QueueSummary: {
          active_total: 0,
          history_total: 0,
          featured: [],
          order_generation: 1,
          unreviewed_issue_total: 0,
          counts: {
            awaiting_decision: 0,
            cancelled: 0,
            completed: 0,
            completed_with_errors: 0,
            failed: 0,
            paused: 0,
            queued: 0,
            running: 0,
          },
        },
      };
    }
    if (typeof q === "object" && "Job" in q) return { Job: job(q.Job.job) };
    if (typeof q === "object" && "QueueWindow" in q) {
      asked.push(q.QueueWindow);
      return new Promise<QueryResult>((resolve) => {
        pending.push({ query: q.QueueWindow, reply: (window) => resolve({ QueueWindow: window }) });
      });
    }
    throw new Error(`unexpected ${JSON.stringify(q)}`);
  };
  type Answer = QueueWindow | ((q: WindowQuery) => QueueWindow);
  function release(index: number, window: Answer): void {
    if (index < 0) throw new Error("no pending QueueWindow request matches");
    const entry = pending.splice(index, 1)[0]!;
    entry.reply(typeof window === "function" ? window(entry.query) : window);
  }
  /** Release the oldest unanswered QueueWindow request matching `match`. */
  function reply(match: (q: WindowQuery) => boolean, window: Answer): void {
    release(pending.findIndex((entry) => match(entry.query)), window);
  }
  /** Release the newest unanswered QueueWindow request matching `match`. */
  function replyNewest(match: (q: WindowQuery) => boolean, window: Answer): void {
    const last = [...pending].reverse().findIndex((entry) => match(entry.query));
    release(last < 0 ? -1 : pending.length - 1 - last, window);
  }
  const waiting = (match: (q: WindowQuery) => boolean) => pending.some((entry) => match(entry.query));
  return { asked, query, reply, replyNewest, waiting };
}

/** Let queued microtasks run until `ready` holds (bounded, so a miss fails instead of hanging). */
async function until(ready: () => boolean): Promise<void> {
  for (let i = 0; i < 50 && !ready(); i += 1) await Promise.resolve();
}

const problems = { ...DEFAULT_FILTER, status: "problems" as const };
const isDefault = (q: WindowQuery) => q.view === "History" && !("filter" in q);
const isProblems = (q: WindowQuery) => q.view === "History" && q.filter?.status === "Problems";

describe("createQueueStore — History filter state", () => {
  it("starts at the default filter with no counts and sends no filter for it", async () => {
    const boundary = controlledBoundary();
    const store = createQueueStore({ query: boundary.query });
    expect(store.historyFilter()).toEqual(DEFAULT_FILTER);
    expect(store.historyCounts()).toBeUndefined();

    const load = store.refreshQueueWindow("History", 0, 50);
    boundary.reply(isDefault, page([1], 1, { problems: 0, completed: 1, cancelled: 0 }));
    await load;

    expect(boundary.asked).toEqual([{ view: "History", offset: 0, len: 50 }]);
    expect(boundary.asked[0]).not.toHaveProperty("filter");
  });

  it("keeps the counts of the latest History reply, with All as their sum", async () => {
    const boundary = controlledBoundary();
    const store = createQueueStore({ query: boundary.query });

    const load = store.refreshQueueWindow("History", 0, 50);
    boundary.reply(isDefault, page([1, 2], 214, { problems: 2, completed: 205, cancelled: 7 }));
    await load;
    expect(store.historyCounts()).toEqual({ all: 214, problems: 2, completed: 205, cancelled: 7 });

    // An Active page never carries History counts and must not clear them.
    const active = store.refreshQueueWindow("Active", 0, 50);
    boundary.reply((q) => q.view === "Active", page([9], 1));
    await active;
    expect(store.historyCounts()).toEqual({ all: 214, problems: 2, completed: 205, cancelled: 7 });
  });

  it("changing the filter reloads History from the top at the page size with the filter, replacing loaded rows", async () => {
    const boundary = controlledBoundary();
    const store = createQueueStore({ query: boundary.query });
    const first = store.refreshQueueWindow("History", 0, 50);
    boundary.reply(isDefault, page([1, 2], 120, { problems: 2, completed: 118, cancelled: 0 }));
    await first;
    const more = store.refreshQueueWindow("History", 2, 50);
    boundary.reply(isDefault, page([3, 4], 120, { problems: 2, completed: 118, cancelled: 0 }));
    await more;
    expect(store.queueWindow("History")()?.jobs.map((j) => j.id)).toEqual([1, 2, 3, 4]);
    boundary.asked.length = 0;

    const change = store.setHistoryFilter(problems);
    expect(store.historyFilter()).toEqual(problems);
    boundary.reply(isProblems, page([3], 2, { problems: 2, completed: 0, cancelled: 0 }));
    await change;

    expect(boundary.asked).toEqual([{ view: "History", offset: 0, len: 50, filter: { status: "Problems" } }]);
    expect(store.queueWindow("History")()).toEqual({ jobs: [job(3)], total: 2 });
    expect(store.historyCounts()).toEqual({ all: 2, problems: 2, completed: 0, cancelled: 0 });
  });

  it("later History refreshes keep sending the chosen filter; Active never sends one", async () => {
    const boundary = controlledBoundary();
    const store = createQueueStore({ query: boundary.query });
    store.openPanel();
    const kinds = { status: "all" as const, kinds: ["copy" as const], path: " lisbon " };
    const change = store.setHistoryFilter(kinds);
    boundary.reply((q) => q.view === "History", page([5], 1, { problems: 0, completed: 1, cancelled: 0 }));
    await change;
    const active = store.refreshQueueWindow("Active", 0, 50);
    boundary.reply((q) => q.view === "Active", page([9], 1));
    await active;
    boundary.asked.length = 0;

    const updated = store.onJobUpdated(9);
    await until(() => boundary.asked.some((q) => q.view === "History"));
    boundary.reply((q) => q.view === "Active", page([9], 1));
    boundary.reply((q) => q.view === "History", page([5], 1, { problems: 0, completed: 1, cancelled: 0 }));
    await updated;

    expect(boundary.asked).toContainEqual({
      view: "History",
      offset: 0,
      len: 50,
      filter: { kinds: ["copy"], path: "lisbon" },
    });
    const activeAsked = boundary.asked.filter((q) => q.view === "Active");
    expect(activeAsked.length).toBeGreaterThan(0);
    expect(activeAsked.every((q) => !("filter" in q))).toBe(true);
  });

  it("a state that asks the same query keeps the typed text but does not reload", async () => {
    const boundary = controlledBoundary();
    const store = createQueueStore({ query: boundary.query });
    await store.setHistoryFilter({ ...DEFAULT_FILTER, path: "  " });
    expect(store.historyFilter().path).toBe("  ");
    expect(boundary.asked).toEqual([]);
  });

  it("ignores a late reply for the previous filter that lands after the new one", async () => {
    const boundary = controlledBoundary();
    const store = createQueueStore({ query: boundary.query });
    const old = store.refreshQueueWindow("History", 0, 50);
    const change = store.setHistoryFilter(problems);

    boundary.reply(isProblems, page([20, 21], 2, { problems: 2, completed: 0, cancelled: 0 }));
    await change;
    boundary.reply(isDefault, page([10, 11, 12], 300, { problems: 2, completed: 290, cancelled: 8 }));
    await old;

    expect(store.queueWindow("History")()).toEqual({ jobs: [job(20), job(21)], total: 2 });
    expect(store.historyCounts()).toEqual({ all: 2, problems: 2, completed: 0, cancelled: 0 });
  });

  it("ignores a late reply for the previous filter that lands first, including a load-more page", async () => {
    const boundary = controlledBoundary();
    const store = createQueueStore({ query: boundary.query });
    const first = store.refreshQueueWindow("History", 0, 2);
    boundary.reply(isDefault, page([10, 11], 300, { problems: 2, completed: 290, cancelled: 8 }));
    await first;

    const loadMore = store.refreshQueueWindow("History", 2, 2);
    const change = store.setHistoryFilter(problems);
    boundary.reply(isDefault, page([12, 13], 300, { problems: 2, completed: 290, cancelled: 8 }));
    await loadMore;
    // Not appended to the old rows, and the old counts stay until the new reply.
    expect(store.queueWindow("History")()).toEqual({ jobs: [job(10), job(11)], total: 300 });

    boundary.reply(isProblems, page([20], 1, { problems: 1, completed: 0, cancelled: 0 }));
    await change;
    expect(store.queueWindow("History")()).toEqual({ jobs: [job(20)], total: 1 });
    expect(store.historyCounts()).toEqual({ all: 1, problems: 1, completed: 0, cancelled: 0 });
  });

  it("says which filter the History window on screen was loaded under", async () => {
    const boundary = controlledBoundary();
    const store = createQueueStore({ query: boundary.query });
    expect(store.historyWindowFilter()).toBeUndefined();
    const first = store.refreshQueueWindow("History", 0, 50);
    boundary.reply(isDefault, page([10, 11], 2));
    await first;
    expect(store.historyWindowFilter()).toEqual(DEFAULT_FILTER);

    const change = store.setHistoryFilter(problems);
    // The filter is chosen, but the rows on screen are still the old filter's.
    expect(store.historyFilter()).toEqual(problems);
    expect(store.historyWindowFilter()).toEqual(DEFAULT_FILTER);
    boundary.reply(isProblems, page([20], 1));
    await change;
    expect(store.historyWindowFilter()).toEqual(problems);
  });

  it("a reload during a filter change never leaves a gap in the new filter's rows (review r2)", async () => {
    const boundary = controlledBoundary();
    const store = createQueueStore({ query: boundary.query });
    store.openPanel();
    const allIds = Array.from({ length: 200 }, (_, i) => i + 1);
    const first = store.refreshQueueWindow("History", 0, 128);
    boundary.reply(isDefault, page(allIds.slice(0, 128), 200));
    await first;
    const second = store.refreshQueueWindow("History", 128, 72);
    boundary.reply(isDefault, page(allIds.slice(128), 200));
    await second;

    const problemIds = Array.from({ length: 300 }, (_, i) => 1000 + i);
    const answer = (q: WindowQuery) => page(problemIds.slice(q.offset, q.offset + q.len), problemIds.length);
    const change = store.setHistoryFilter(problems);
    const update = store.onJobUpdated(5);
    await until(() => boundary.asked.filter(isProblems).length >= 2);

    // The reload's first page lands, then the filter's own page, then anything the reload asked next.
    boundary.replyNewest(isProblems, answer);
    await until(() => false);
    boundary.reply((q) => isProblems(q) && q.offset === 0, answer);
    await change;
    while (boundary.waiting(isProblems)) {
      boundary.reply(isProblems, answer);
      await until(() => false);
    }
    await update;

    const shown = store.queueWindow("History")()?.jobs.map((j) => j.id) ?? [];
    expect(shown.length).toBeGreaterThan(0);
    expect(shown).toEqual(problemIds.slice(0, shown.length));
    // The reload did not take the old filter's 200 rows as this filter's depth.
    expect(boundary.asked.filter(isProblems).every((q) => q.offset === 0 && q.len === 50)).toBe(true);
  });

  it("dismissing a row reloads History with the current filter", async () => {
    const boundary = controlledBoundary();
    const store = createQueueStore({ query: boundary.query, dispatch: async () => null });
    const change = store.setHistoryFilter(problems);
    boundary.reply(isProblems, page([20, 21], 2, { problems: 2, completed: 0, cancelled: 0 }));
    await change;
    boundary.asked.length = 0;

    const dismiss = store.dismissHistoryJob(20);
    await until(() => boundary.asked.length > 0);
    boundary.reply(isProblems, page([21], 1, { problems: 1, completed: 0, cancelled: 0 }));
    await dismiss;

    expect(boundary.asked).toEqual([{ view: "History", offset: 0, len: 50, filter: { status: "Problems" } }]);
    expect(store.historyCounts()?.problems).toBe(1);
  });
});
