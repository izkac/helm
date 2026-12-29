import { describe, expect, it } from "vitest";

import type { Command, JobInfo, Observation, Query, QueryResult } from "../generated/api";
import { createQueueStore } from "./store";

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

describe("createQueueStore — detailsJobId", () => {
  it("is undefined until openDetails, then holds that job id and fetches TransferDetail", async () => {
    const obs = observation({ current_item: { path: "/x/reel.mov", total: "Unknown", transferred: "Unknown" } });
    const asked: Query[] = [];
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        asked.push(q);
        if (typeof q === "object" && "TransferDetail" in q) {
          return { TransferDetail: obs };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    expect(store.detailsJobId()).toBeUndefined();
    await store.openDetails(7);
    expect(store.detailsJobId()).toBe(7);
    expect(asked).toEqual([{ TransferDetail: { job: 7 } }]);
    expect(store.transferDetail(7)()).toEqual(obs);
  });

  it("openDetails does not open the queue drawer", async () => {
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (typeof q === "object" && "TransferDetail" in q) {
          return { TransferDetail: observation() };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    await store.openDetails(7);
    expect(store.panelOpen()).toBe(false);
  });

  it("closeDetails clears the id and dispatches neither PauseJob nor CancelJob", async () => {
    const sent: Command[] = [];
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (typeof q === "object" && "TransferDetail" in q) {
          return { TransferDetail: observation() };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
      dispatch: async (command) => {
        sent.push(command);
        return null;
      },
    });

    await store.openDetails(7);
    store.closeDetails();
    expect(store.detailsJobId()).toBeUndefined();
    expect(sent).toEqual([]);
  });

  it("Review from open Details closes Details before the conflict card reopens", async () => {
    const inspected: JobInfo = {
      id: 9,
      verb: "copy",
      state: "AwaitingDecision",
      progress: { items_done: 1, items_total: 4, bytes_done: 10, bytes_total: 40 },
      generation: 1,
      failure_count: 0,
      skipped: 0,
      parked_on: { source: "/src/x", target: "/dst/x", existing_is_dir: false, existing_size: 1 },
      awaiting_resume: false,
    };
    const sent: Command[] = [];
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (typeof q === "object" && "TransferDetail" in q) {
          return { TransferDetail: observation() };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
      dispatch: async (command) => {
        sent.push(command);
        return null;
      },
    });

    await store.openDetails(inspected.id);
    expect(store.detailsJobId()).toBe(inspected.id);

    await store.runJobAction(inspected, "reopenConflict");

    expect(store.detailsJobId()).toBeUndefined();
    expect(store.focusedConflictId()).toBe(inspected.id);
    expect(sent).toEqual([]);
  });
});
