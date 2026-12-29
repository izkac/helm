import { describe, expect, it } from "vitest";

import type { JobInfo, Observation, Query, QueryResult } from "../generated/api";
import { createQueueStore } from "./store";

function job(id: number, state: JobInfo["state"] = "Running"): JobInfo {
  return {
    id,
    verb: "copy",
    state,
    progress: { items_done: 4, items_total: 4, bytes_done: 40, bytes_total: 40 },
    generation: 2,
    failure_count: 0,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
  };
}

function observation(): Observation {
  return {
    generation: 2,
    phase: "Settled",
    route: { Transfer: { destination: "temp", sources: { count: 1, representative: "a.mp4" } } },
    total: { Known: 40 },
    unit: "Bytes",
    timing: { elapsed: { KnownMs: 4000 }, eta_ms: null, rate_bytes_per_sec: null },
    file_outcomes: { succeeded: 1, skipped: 0, failed: 0, pending: 0, split_known: true },
    current_item: null,
  };
}

describe("createQueueStore — details stay open through completion", () => {
  it("keeps detailsJobId set when the inspected job becomes Completed", async () => {
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (q === "Jobs") return { Jobs: [job(7, "Completed")] };
        if (typeof q === "object" && "Job" in q) return { Job: job(7, "Completed") };
        if (q === "Undo") return { Undo: { state: "Empty", disabled_reason: "Nothing to undo" } };
        if (typeof q === "object" && "TransferDetail" in q) return { TransferDetail: observation() };
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    await store.openDetails(7);
    expect(store.detailsJobId()).toBe(7);
    await store.onJobUpdated(7);
    expect(store.detailsJobId()).toBe(7);
    expect(store.job(7)()?.state).toBe("Completed");
  });
});
