import { describe, expect, it, vi } from "vitest";

import type { Command, JobInfo, Query, QueryResult } from "../generated/api";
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
    parked_on:
      state === "AwaitingDecision"
        ? { source: "/src/x", target: "/dst/x", existing_is_dir: false, existing_size: 1 }
        : null,
    awaiting_resume: false,
  };
}

describe("createQueueStore control dispatch", () => {
  it("dispatches global undo only when authoritative status is Ready and refreshes the visible job", async () => {
    const reverse = { ...job(18, "Running"), verb: "undo" };
    const sent: Command[] = [];
    let afterDispatch = false;
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (q === "Undo") {
          return afterDispatch
            ? { Undo: { state: "Empty", disabled_reason: "Nothing to undo" } }
            : { Undo: { state: "Ready", source_job_id: 7, operation_label: "copy" } };
        }
        if (q === "Jobs") return { Jobs: afterDispatch ? [reverse] : [] };
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
      dispatch: async (command) => {
        sent.push(command);
        afterDispatch = true;
        return null;
      },
    });

    await store.refreshUndo();
    expect(await store.runUndo()).toBe(true);

    expect(sent).toEqual([{ Execute: { id: "file.undo" } }]);
    expect(store.jobs()).toEqual([reverse]);
    expect(store.undo()?.state).toBe("Empty");
  });

  it.each(["Empty", "Busy", "Unavailable"] as const)(
    "%s global undo status dispatches nothing",
    async (state) => {
      const dispatch = vi.fn(async () => null);
      const store = createQueueStore({
        query: async (q: Query): Promise<QueryResult> => {
          expect(q).toBe("Undo");
          return { Undo: { state, disabled_reason: `${state} reason` } };
        },
        dispatch,
      });

      await store.refreshUndo();
      expect(await store.runUndo()).toBe(false);
      expect(dispatch).not.toHaveBeenCalled();
    },
  );

  it("dispatches PauseJob / ResumeJob / ResumeRecovered / CancelJob by state", async () => {
    const sent: Command[] = [];
    const store = createQueueStore({
      query: async () => ({ Jobs: [] }),
      dispatch: async (c) => {
        sent.push(c);
        return null;
      },
    });

    await store.pauseJob(1);
    await store.resumeJob(2);
    await store.resumeRecoveredJob(3);
    await store.cancelJob(4);

    expect(sent).toEqual([
      { PauseJob: { job: 1 } },
      { ResumeJob: { job: 2 } },
      { ResumeRecovered: { job: 3 } },
      { CancelJob: { job: 4 } },
    ]);
  });

  it("runJobAction maps Queued Resume to ResumeRecovered and Paused to ResumeJob", async () => {
    const sent: Command[] = [];
    const store = createQueueStore({
      query: async () => ({ Jobs: [] }),
      dispatch: async (c) => {
        sent.push(c);
        return null;
      },
    });

    await store.runJobAction(job(10, "Queued"), "resumeRecovered");
    await store.runJobAction(job(11, "Paused"), "resume");
    await store.runJobAction(job(12, "Running"), "pause");

    expect(sent).toEqual([
      { ResumeRecovered: { job: 10 } },
      { ResumeJob: { job: 11 } },
      { PauseJob: { job: 12 } },
    ]);
  });

  it("resolveConflict dispatches ResolveConflict with apply_to_all", async () => {
    const sent: Command[] = [];
    const store = createQueueStore({
      query: async () => ({ Jobs: [] }),
      dispatch: async (c) => {
        sent.push(c);
        return null;
      },
    });

    await store.resolveConflict(8, "Skip", true);
    expect(sent).toEqual([
      { ResolveConflict: { job: 8, decision: "Skip", apply_to_all: true } },
    ]);
  });

  it("dismissConflict sends no command", async () => {
    const dispatch = vi.fn(async () => null);
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (q === "Jobs") {
          return { Jobs: [job(5, "AwaitingDecision")] };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
      dispatch,
    });

    await store.refreshJobs();
    expect(store.focusedConflictId()).toBe(5);
    store.dismissConflict();
    expect(store.focusedConflictId()).toBeNull();
    expect(dispatch).not.toHaveBeenCalled();
  });

  it("forwards the caller's displayed generation through the ordinary dispatcher", async () => {
    const sent: Command[] = [];
    const store = createQueueStore({
      query: async () => ({ Jobs: [] }),
      dispatch: async (c) => { sent.push(c); return null; },
    });
    await store.resolveConflict(8, "Overwrite", false, 37);
    expect(sent).toEqual([{ ResolveConflict: { job: 8, decision: "Overwrite", apply_to_all: false, expected_generation: 37 } }]);
  });
});

describe("createQueueStore startup show-and-wait", () => {
  it("refreshJobs lists abandoned Queued work and never auto-resumes", async () => {
    const abandoned = job(42, "Queued");
    const dispatch = vi.fn(async () => null);
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        expect(q).toBe("Jobs");
        return { Jobs: [abandoned] };
      },
      dispatch,
    });

    const listed = await store.refreshJobs();
    expect(listed).toEqual([abandoned]);
    expect(store.jobs()).toEqual([abandoned]);
    expect(dispatch).not.toHaveBeenCalled();
  });

  it("auto-opens a focused conflict when a job enters AwaitingDecision", async () => {
    let listed: JobInfo[] = [job(1, "Running")];
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (q === "Jobs") return { Jobs: listed };
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
      dispatch: async () => null,
    });

    await store.refreshJobs();
    expect(store.focusedConflictId()).toBeNull();

    listed = [job(1, "AwaitingDecision")];
    await store.refreshJobs();
    expect(store.focusedConflictId()).toBe(1);
  });
});
