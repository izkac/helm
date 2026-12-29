import { describe, expect, it } from "vitest";

import type { FileOutcomeRow, FileOutcomeWindow, Query, QueryResult } from "../generated/api";
import { createQueueStore, outcomeBase } from "./store";

// Core keeps only the newest ~1024 outcomes per job; a 134k-file copy asked
// for index 0 and showed nothing but "Expired" rows.
describe("file outcome window anchoring", () => {
  it("re-asks from what core still retains when the head read comes back expired", async () => {
    const asked: number[] = [];
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (typeof q === "object" && q !== null && "FileOutcomeWindow" in q) {
          const { offset, len } = q.FileOutcomeWindow;
          asked.push(offset);
          const rows: FileOutcomeRow[] = Array.from({ length: len }, (_, i) =>
            offset + i < 37_780
              ? "Expired"
              : { Pending: { path: `/S/Archive/f${offset + i}`, total: { Known: 1 } } },
          );
          const page: FileOutcomeWindow = { rows, total: 134_287, retained_from: 37_780, generation: 1 };
          return { FileOutcomeWindow: page };
        }
        throw new Error(`unexpected query ${JSON.stringify(q)}`);
      },
    });
    await store.refreshFileOutcomeWindow(7, 0, 50);
    expect(asked).toEqual([0, 37_780]);
    expect(store.fileOutcomeOffset(7)()).toBe(37_780);
    expect(store.fileOutcomeWindow(7)()?.rows[0]).toEqual({
      Pending: { path: "/S/Archive/f37780", total: { Known: 1 } },
    });
  });

  it("follows the settle frontier while running and shows the last page when done", () => {
    const page = { retained_from: 37_780, total: 134_287 };
    const running = { file_outcomes: { succeeded: 38_800, skipped: 0, failed: 18, pending: 0, split_known: true } };
    expect(outcomeBase(page, running, 50)).toBe(38_813);
    const done = { file_outcomes: { succeeded: 134_287, skipped: 0, failed: 0, pending: 0, split_known: true } };
    expect(outcomeBase(page, done, 50)).toBe(134_237);
    expect(outcomeBase(page, undefined, 50)).toBe(37_780);
    expect(outcomeBase({ retained_from: 0, total: 3 }, undefined, 50)).toBe(0);
  });

  it("clears expired rows without a second doomed request when nothing is retained", async () => {
    const asked: number[] = [];
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (typeof q === "object" && q !== null && "FileOutcomeWindow" in q) {
          asked.push(q.FileOutcomeWindow.offset);
          const page: FileOutcomeWindow = {
            rows: ["Expired", "Expired"],
            total: 537,
            retained_from: 537,
            generation: 1,
          };
          return { FileOutcomeWindow: page };
        }
        throw new Error(`unexpected query ${JSON.stringify(q)}`);
      },
    });
    await store.refreshFileOutcomeWindow(9, 0, 50);
    expect(asked).toEqual([0]);
    expect(store.fileOutcomeWindow(9)()?.rows).toEqual([]);
    expect(store.fileOutcomeWindow(9)()?.total).toBe(537);
    expect(store.fileOutcomeOffset(9)()).toBe(537);
  });
});
