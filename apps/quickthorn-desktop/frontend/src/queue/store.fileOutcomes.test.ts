/**
 * `FileOutcomeRow::Settled` fixtures here carry `transferred`/`total`
 * (task 9.3, `workspace-operations-redesign`) — these tests exercise paging
 * and generation replacement, not byte values, so the numbers are
 * placeholders rather than fixture-derived facts.
 */
import { describe, expect, it } from "vitest";

import type {
  Command,
  FileOutcomeWindow,
  JobErrorWindow,
  JobInfo,
  Query,
  QueryResult,
} from "../generated/api";
import { FILE_OUTCOME_PAGE_SIZE } from "./fileOutcomes";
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

describe("createQueueStore — FileOutcomeWindow", () => {
  it("is undefined until fetched, then holds that job's page and asks with an explicit bounded len", async () => {
    const page: FileOutcomeWindow = {
      rows: [{ Settled: { path: "/a.jpg", result: "Succeeded", transferred: { Known: 10 }, total: { Known: 10 } } }, "Expired"],
      total: 4,
      retained_from: 1,
      generation: 3,
    };
    const asked: Query[] = [];
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        asked.push(q);
        if (typeof q === "object" && "FileOutcomeWindow" in q) {
          return { FileOutcomeWindow: page };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    expect(store.fileOutcomeWindow(7)()).toBeUndefined();
    const result = await store.refreshFileOutcomeWindow(7, 0, FILE_OUTCOME_PAGE_SIZE);
    expect(result).toEqual(page);
    expect(store.fileOutcomeWindow(7)()).toEqual(page);
    expect(asked).toEqual([
      { FileOutcomeWindow: { job: 7, offset: 0, len: FILE_OUTCOME_PAGE_SIZE } },
    ]);
    const request = asked[0];
    if (typeof request === "object" && "FileOutcomeWindow" in request) {
      expect(request.FileOutcomeWindow.len).toBeLessThanOrEqual(128);
    }
  });

  it("queues a follow-up FileOutcomeWindow using the latest offset and len for that job", async () => {
    const first: FileOutcomeWindow = {
      rows: [{ Settled: { path: "/first.jpg", result: "Succeeded", transferred: { Known: 10 }, total: { Known: 10 } } }],
      total: 8,
      retained_from: 1,
      generation: 2,
    };
    const followUp: FileOutcomeWindow = {
      rows: [{ Settled: { path: "/follow.jpg", result: "Succeeded", transferred: { Known: 10 }, total: { Known: 10 } } }],
      total: first.total,
      retained_from: 2,
      generation: first.generation + 1,
    };
    const asked: Query[] = [];
    let release: (() => void) | undefined;
    const hang = new Promise<void>((resolve) => {
      release = resolve;
    });
    let fetches = 0;
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (typeof q === "object" && "FileOutcomeWindow" in q) {
          fetches += 1;
          asked.push(q);
          if (fetches === 1) {
            await hang;
            return { FileOutcomeWindow: first };
          }
          return { FileOutcomeWindow: followUp };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    const firstRefresh = store.refreshFileOutcomeWindow(7, 0, 10);
    await waitUntil(() => fetches >= 1);
    void store.refreshFileOutcomeWindow(7, 4, 8);
    void store.refreshFileOutcomeWindow(7, 6, 3);
    expect(fetches).toBe(1);

    release?.();
    await firstRefresh;
    await waitUntil(() => fetches >= 2);

    expect(fetches).toBe(2);
    const queued = asked[1];
    expect(queued).toEqual({ FileOutcomeWindow: { job: 7, offset: 6, len: 3 } });
    expect(store.fileOutcomeWindow(7)()?.generation).toBe(followUp.generation);
  });

  it("a newer FileOutcomeWindow generation replaces rows instead of merging with the previous generation", async () => {
    const shown: FileOutcomeWindow = {
      rows: [{ Settled: { path: "/kept-from-old.jpg", result: "Succeeded", transferred: { Known: 10 }, total: { Known: 10 } } }],
      total: 4,
      retained_from: 1,
      generation: 2,
    };
    const newer: FileOutcomeWindow = {
      rows: [{ Settled: { path: "/only-new.jpg", result: "Succeeded", transferred: { Known: 10 }, total: { Known: 10 } } }],
      total: shown.total,
      retained_from: 2,
      generation: shown.generation + 1,
    };
    let page = shown;
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (typeof q === "object" && "FileOutcomeWindow" in q) {
          return { FileOutcomeWindow: page };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    await store.refreshFileOutcomeWindow(7, 0, shown.rows.length);
    expect(store.fileOutcomeWindow(7)()).toEqual(shown);

    page = newer;
    await store.refreshFileOutcomeWindow(7, shown.rows.length, newer.rows.length);

    const landed = store.fileOutcomeWindow(7)();
    expect(landed?.generation).toBe(newer.generation);
    expect(landed?.rows).toEqual(newer.rows);
    expect(landed?.rows).not.toContainEqual(shown.rows[0]);
  });
});

async function waitUntil(predicate: () => boolean): Promise<void> {
  for (let attempt = 0; attempt < 50; attempt++) {
    if (predicate()) return;
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
  throw new Error("timed out waiting for query to start");
}

describe("createQueueStore — AcknowledgeIssues", () => {
  it("sends the version actually displayed, not a guessed generation, and does not clear errors", async () => {
    const errors: JobErrorWindow = {
      errors: [{ path: "/a.bin", reason: "read failed" }],
      total: 2,
    };
    const sent: Command[] = [];
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (typeof q === "object" && "JobErrors" in q) return { JobErrors: errors };
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
      dispatch: async (command) => {
        sent.push(command);
        return null;
      },
    });

    const loaded = await store.refreshJobErrors(7);
    await store.acknowledgeIssues(7, loaded.total);
    expect(sent).toEqual([{ AcknowledgeIssues: { job: 7, version: loaded.total } }]);
    expect(sent[0]).not.toEqual({ AcknowledgeIssues: { job: 7, version: job(7).generation } });
    expect(store.jobErrors(7)()).toEqual(errors);
  });
});

describe("createQueueStore — reopenConflict stays the conflict route", () => {
  it("runJobAction reopenConflict does not dispatch AcknowledgeIssues or invent a second conflict command", async () => {
    const sent: Command[] = [];
    const store = createQueueStore({
      query: async (): Promise<QueryResult> => ({ Jobs: [] }),
      dispatch: async (command) => {
        sent.push(command);
        return null;
      },
    });

    await store.runJobAction(
      {
        ...job(9, "AwaitingDecision"),
        parked_on: { source: "/src/x", target: "/dst/x", existing_is_dir: false, existing_size: 1 },
      },
      "reopenConflict",
    );
    expect(sent).toEqual([]);
    expect(store.focusedConflictId()).toBe(9);
  });
});
