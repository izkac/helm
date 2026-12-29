import { expect, it, vi } from "vitest";

import type { JobInfo, Observation, Query, QueryResult } from "../generated/api";
import { createQueueStore } from "../queue/store";
import { createArchiveTestResults } from "./archiveTestResults";

const job: JobInfo = {
  id: 7, verb: "test-archive", state: "Running", generation: 1,
  progress: { items_done: 0, items_total: 1, bytes_done: 0, bytes_total: 4 },
  awaiting_resume: false, failure_count: 0, skipped: 0,
};

const targets = { count: 1, representative: "/incoming/backup.zip" };
const observation: Observation = {
  archive_test: { checked: 1, ok: 1, failures: [], overflow: 0 },
  generation: 2, phase: "Settled", route: { Modify: { targets } },
  total: { Known: 1 }, unit: "Items", timing: { elapsed: { KnownMs: 1 } },
  file_outcomes: { succeeded: 1, skipped: 0, failed: 0, pending: 0, split_known: true },
};

it("opens the completed archive test from its job update and shows each result once", async () => {
  let updated = job;
  const query = vi.fn(async (query: Query): Promise<QueryResult> => {
    if (query === "Jobs") return { Jobs: [updated] };
    if (query === "Undo") return { Undo: { state: "Empty" } };
    if (typeof query === "object" && "Job" in query) return { Job: updated };
    if (typeof query === "object" && "TransferDetail" in query) return { TransferDetail: observation };
    throw new Error("Unexpected query");
  });
  const results = createArchiveTestResults(vi.fn());
  const queue = createQueueStore({ query, onTerminalJob: results.onTerminalJob });
  const detail = { TransferDetail: { job: job.id } };

  await queue.onJobUpdated(job.id);
  expect(query).not.toHaveBeenCalledWith(detail);

  updated = { ...job, state: "Completed", generation: observation.generation };
  await queue.onJobUpdated(job.id);
  expect(query).toHaveBeenCalledWith(detail);
  expect(results.current()).toEqual({ archives: targets, summary: observation.archive_test });

  results.dismiss();
  await queue.onJobUpdated(job.id);
  expect(results.current()).toBeUndefined();
  expect(query.mock.calls.filter(([request]) => typeof request === "object" && "TransferDetail" in request))
    .toEqual([[detail]]);
});
