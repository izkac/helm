import { readFileSync } from "node:fs";
import { expect, it, vi } from "vitest";
import type { JobInfo, JobState, Query, QueryResult } from "./generated/api";
import { createQueueStore } from "./queue/store";
import { ClipboardController } from "./clipboard/controller";
import { CoreCommandGateway } from "./coreCommandGateway";

const flush = async () => { for (let i = 0; i < 10; i++) await Promise.resolve(); };
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}
function job(state: JobState): JobInfo {
  return { id: 8, verb: "copy", state, generation: 1, failure_count: 0, skipped: 0,
    parked_on: null, awaiting_resume: false,
    progress: { items_done: 0, items_total: 0, bytes_done: 0, bytes_total: 0 } };
}
it.each<JobState>(["Completed", "CompletedWithErrors", "Cancelled", "Failed"])(
  "requests reconciliation only after the authoritative %s job response lands", async state => {
    const response = deferred<QueryResult>();
    const refresh = vi.fn();
    const deps = {
      query: async (q: Query): Promise<QueryResult> => {
        if (q === "Jobs") return { Jobs: [job("Running")] };
        if (q === "Undo") return { Undo: { state: "Empty", disabled_reason: "empty" } };
        return response.promise;
      },
      onTerminalJob: refresh,
    };
    const queue = createQueueStore(deps);
    const update = queue.onJobUpdated(8);
    await flush();
    expect(refresh).not.toHaveBeenCalled();
    response.resolve({ Job: job(state) });
    await update;
    expect(queue.job(8)()?.state).toBe(state);
    expect(refresh).toHaveBeenCalledTimes(1);
  },
);
it.each<JobState | null>(["Queued", "Running", "Paused", "AwaitingDecision", null])(
  "does not request pane windows for a %s job", async state => {
    const refresh = vi.fn();
    const deps = {
      query: async (q: Query): Promise<QueryResult> => {
        if (q === "Jobs") return { Jobs: [job("Completed")] };
        if (q === "Undo") return { Undo: { state: "Empty", disabled_reason: "empty" } };
        return { Job: state == null ? null : job(state) };
      },
      onTerminalJob: refresh,
    };
    await createQueueStore(deps).onJobUpdated(8);
    expect(refresh).not.toHaveBeenCalled();
  },
);
const source = { source_id: 21, pane: "left" as const, tab: 2, generation: 8, fallback_index: null };
it.each(["file.clipboard_cut", "file.clipboard_copy", "file.copy_names"])(
  "%s refreshes rows after native publication finishes", async id => {
    const publication = deferred<void>();
    const refresh = vi.fn();
    const controller = new ClipboardController({
      gateway: new CoreCommandGateway(async () => ({ FileExport: { ...source, cut_offer: 73,
        directory: "/source", entries: [{ name: "a.txt", path: "/source/a.txt", os_path: "/source/a.txt" }] } })),
      native: { write: () => publication.promise, read: vi.fn(), finish: vi.fn(), clear: vi.fn(), reconcile: vi.fn() },
      message: vi.fn(), accepted: vi.fn(), settled: refresh,
    });
    const action = controller.run(id, source, null);
    await flush();
    expect(refresh).not.toHaveBeenCalled();
    publication.resolve();
    await action;
    expect(refresh).toHaveBeenCalledTimes(1);
  },
);
it("refreshes after failed Cut publication cleanup without hiding the failure", async () => {
  let pending = false;
  let observedPending: boolean | undefined;
  const message = vi.fn();
  const controller = new ClipboardController({
    gateway: new CoreCommandGateway(async () => {
      pending = true;
      return { FileExport: { ...source, cut_offer: 73, directory: "/source",
        entries: [{ name: "a.txt", path: "/source/a.txt", os_path: "/source/a.txt" }] } };
    }),
    native: { write: async () => {
      await Promise.resolve();
      pending = false; // Native IPC resolves/rejects only after scoped core cleanup.
      throw new Error("clipboard unavailable");
    }, read: vi.fn(), finish: vi.fn(), clear: vi.fn(), reconcile: vi.fn() },
    message, accepted: vi.fn(), settled: () => { observedPending = pending; },
  });
  await controller.run("file.clipboard_cut", source, null);
  expect(observedPending).toBe(false);
  expect(message).toHaveBeenLastCalledWith("clipboard unavailable");
});
it("connects real shell queue and clipboard completion to the shared pane refresh", () => {
  const main = readFileSync(new URL("./main.tsx", import.meta.url), "utf8");
  // The handler may take (job, readDetail): the archive-test result dialog reads them.
  expect(main).toMatch(/onTerminalJob:\s*\([^)]*\)\s*=>\s*(?:\{[^}]*?)?refreshReconciledPanes\(\)/);
  expect(main).toMatch(/settled:\s*\(\)\s*=>\s*refreshReconciledPanes\(\)/);
});
it("keeps its terminal observation when an older Running response overwrites the cache", async () => {
  const firstJob = deferred<QueryResult>();
  const secondJob = deferred<QueryResult>();
  const terminalUndo = deferred<QueryResult>();
  const earlierUndo = deferred<QueryResult>();
  const jobReplies = [firstJob, secondJob];
  // The terminal answer arrives first, so its call also asks for Undo first.
  const undoReplies = [terminalUndo, earlierUndo];
  const refresh = vi.fn();
  const queue = createQueueStore({
    query: async (q: Query): Promise<QueryResult> => {
      if (q === "Jobs") return { Jobs: [] };
      if (q === "Undo") return undoReplies.shift()!.promise;
      return jobReplies.shift()!.promise;
    },
    onTerminalJob: refresh,
  });
  const earlier = queue.onJobUpdated(8);
  const terminal = queue.onJobUpdated(8);
  secondJob.resolve({ Job: job("Completed") });
  await flush();
  expect(queue.job(8)()?.state).toBe("Completed");
  expect(refresh).not.toHaveBeenCalled(); // Terminal call still awaits Undo.
  firstJob.resolve({ Job: job("Running") });
  await flush();
  const undo: QueryResult = { Undo: { state: "Empty", disabled_reason: "empty" } };
  earlierUndo.resolve(undo);
  await earlier;
  expect(refresh).not.toHaveBeenCalled(); // Earlier call observed only Running.
  terminalUndo.resolve(undo);
  await terminal;
  expect(refresh).toHaveBeenCalledTimes(1);
});
