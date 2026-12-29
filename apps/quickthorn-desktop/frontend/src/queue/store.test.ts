import { describe, expect, it, vi } from "vitest";

import type {
  JobErrorWindow,
  JobInfo,
  Query,
  QueryResult,
  UndoInfo,
} from "../generated/api";
import { createQueueStore } from "./store";

function progress() {
  return { items_done: 0, items_total: 0, bytes_done: 0, bytes_total: 0 };
}

function job(id: number, state: JobInfo["state"] = "Running"): JobInfo {
  return {
    id,
    verb: "copy",
    state,
    progress: progress(),
    generation: 1,
    failure_count: 0,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
  };
}

const undoStates: [string, UndoInfo][] = [
  ["Empty", { state: "Empty", disabled_reason: "Nothing to undo" }],
  ["Busy", { state: "Busy", disabled_reason: "Wait for file work to finish" }],
  ["Ready", { state: "Ready", source_job_id: 41, operation_label: "copy" }],
  [
    "Unavailable",
    {
      state: "Unavailable",
      source_job_id: 42,
      operation_label: "permanent delete",
      disabled_reason: "Permanent delete cannot be undone",
    },
  ],
];

describe("createQueueStore", () => {
  it.each(undoStates)(
    "loads the authoritative %s undo state from Query::Undo",
    async (_name, info) => {
      const runQuery = vi.fn(async (q: Query): Promise<QueryResult> => {
        expect(q).toBe("Undo");
        return { Undo: info };
      });

      const store = createQueueStore({ query: runQuery });
      expect(store.undo()).toBeUndefined();

      await store.refreshUndo();

      expect(store.undo()).toEqual(info);
      expect(runQuery).toHaveBeenCalledTimes(1);
    },
  );

  it("loads Jobs from the query surface and stores them", async () => {
    const listed = [job(1), job(2, "Completed")];
    const runQuery = vi.fn(async (q: Query): Promise<QueryResult> => {
      expect(q).toBe("Jobs");
      return { Jobs: listed };
    });

    const store = createQueueStore({ query: runQuery });
    await store.refreshJobs();

    expect(store.jobs()).toEqual(listed);
    expect(runQuery).toHaveBeenCalledTimes(1);
  });

  it("loads one Job by id", async () => {
    const one = job(7, "Paused");
    const runQuery = vi.fn(async (q: Query): Promise<QueryResult> => {
      expect(q).toEqual({ Job: { job: 7 } });
      return { Job: one };
    });

    const store = createQueueStore({ query: runQuery });
    const got = await store.refreshJob(7);

    expect(got).toEqual(one);
    expect(store.job(7)()).toEqual(one);
  });

  it("loads JobErrors only when asked (failures visible)", async () => {
    const window_: JobErrorWindow = {
      errors: [{ path: "/a", reason: "denied" }],
      total: 1,
    };
    const runQuery = vi.fn(async (q: Query): Promise<QueryResult> => {
      expect(q).toEqual({ JobErrors: { job: 3, offset: 0, len: 50 } });
      return { JobErrors: window_ };
    });

    const store = createQueueStore({ query: runQuery });
    const got = await store.refreshJobErrors(3);

    expect(got).toEqual(window_);
    expect(store.jobErrors(3)()).toEqual(window_);
  });

  it("onJobUpdated refreshes Jobs and the affected Job, and JobErrors when visible", async () => {
    const listed = [job(3)];
    const one = job(3, "Running");
    const errors: JobErrorWindow = { errors: [], total: 0 };
    const runQuery = vi.fn(async (q: Query): Promise<QueryResult> => {
      if (q === "Jobs") return { Jobs: listed };
      if (typeof q === "object" && "Job" in q) return { Job: one };
      if (typeof q === "object" && "JobErrors" in q) return { JobErrors: errors };
      if (q === "Undo") return { Undo: { state: "Busy", disabled_reason: "Working" } };
      throw new Error(`unexpected query ${JSON.stringify(q)}`);
    });

    const store = createQueueStore({ query: runQuery });
    // Failures are visible once JobErrors has been loaded for this job.
    await store.refreshJobErrors(3);
    runQuery.mockClear();

    await store.onJobUpdated(3);

    const kinds = runQuery.mock.calls.map(([q]) =>
      q === "Jobs"
        ? "Jobs"
        : q === "Undo"
          ? "Undo"
          : typeof q === "object" && "Job" in q
            ? "Job"
            : "JobErrors",
    );
    expect(kinds).toContain("Jobs");
    expect(kinds).toContain("Job");
    expect(kinds).toContain("JobErrors");
    expect(kinds).toContain("Undo");
  });

  it("onJobUpdated re-queries undo instead of deriving it from the event address", async () => {
    const before: UndoInfo = {
      state: "Busy",
      source_job_id: 17,
      operation_label: "copy",
      disabled_reason: "Wait for file work to finish",
    };
    const after: UndoInfo = {
      state: "Ready",
      source_job_id: 17,
      operation_label: "copy",
    };
    let authoritative = before;
    const runQuery = vi.fn(async (q: Query): Promise<QueryResult> => {
      if (q === "Undo") return { Undo: authoritative };
      if (q === "Jobs") return { Jobs: [job(17, "Completed")] };
      if (typeof q === "object" && "Job" in q) return { Job: job(17, "Completed") };
      throw new Error(`unexpected query ${JSON.stringify(q)}`);
    });

    const store = createQueueStore({ query: runQuery });
    await store.refreshUndo();
    expect(store.undo()).toEqual(before);

    authoritative = after;
    await store.onJobUpdated(17);

    expect(store.undo()).toEqual(after);
    expect(runQuery.mock.calls.filter(([q]) => q === "Undo")).toHaveLength(2);
  });

  it("onJobUpdated does not refresh JobErrors when failures are not visible", async () => {
    const runQuery = vi.fn(async (q: Query): Promise<QueryResult> => {
      if (q === "Jobs") return { Jobs: [] };
      if (q === "Undo") return { Undo: { state: "Empty", disabled_reason: "Nothing to undo" } };
      if (typeof q === "object" && "Job" in q) return { Job: null };
      throw new Error(`JobErrors must not be queried: ${JSON.stringify(q)}`);
    });

    const store = createQueueStore({ query: runQuery });
    await store.onJobUpdated(9);

    const askedErrors = runQuery.mock.calls.some(
      ([q]) => typeof q === "object" && q !== null && "JobErrors" in q,
    );
    expect(askedErrors).toBe(false);
  });

  it("onJobUpdated patches steady Running progress ticks without refetching Jobs, History, or Busy Undo", async () => {
    let runningJob: JobInfo = {
      ...job(11, "Running"),
      generation: 1,
      progress: { items_done: 10, items_total: 100, bytes_done: 100, bytes_total: 1000 },
    };
    const busyUndo: UndoInfo = {
      state: "Busy",
      source_job_id: 11,
      operation_label: "copy",
      disabled_reason: "Wait for file work to finish",
    };
    const runQuery = vi.fn(async (q: Query): Promise<QueryResult> => {
      if (q === "Jobs") return { Jobs: [runningJob] };
      if (q === "Undo") return { Undo: busyUndo };
      if (typeof q === "object" && "Job" in q) return { Job: runningJob };
      if (typeof q === "object" && "QueueWindow" in q) {
        return {
          QueueWindow: {
            total: q.QueueWindow.view === "Active" ? 1 : 0,
            jobs: q.QueueWindow.view === "Active" ? [runningJob] : [],
            order_generation: 1,
          },
        };
      }
      throw new Error(`unexpected query ${JSON.stringify(q)}`);
    });

    const store = createQueueStore({ query: runQuery });
    await store.refreshJobs();
    await store.refreshUndo();
    await store.refreshQueueWindow("Active", 0, 20);
    runQuery.mockClear();

    runningJob = {
      ...runningJob,
      generation: 2,
      progress: { items_done: 55, items_total: 100, bytes_done: 550, bytes_total: 1000 },
    };
    await store.onJobUpdated(11);

    expect(store.job(11)()?.progress.items_done).toBe(55);
    expect(store.jobs()[0]?.progress.items_done).toBe(55);
    expect(store.queueWindow("Active")()?.jobs[0]?.progress.items_done).toBe(55);
    expect(runQuery.mock.calls).toEqual([[{ Job: { job: 11 } }]]);
  });

  it("exposes panelOpen toggled by openPanel / closePanel", () => {
    const store = createQueueStore({
      query: async () => {
        throw new Error("unused");
      },
    });
    expect(store.panelOpen()).toBe(false);
    store.openPanel();
    expect(store.panelOpen()).toBe(true);
    store.closePanel();
    expect(store.panelOpen()).toBe(false);
  });
});
