import { describe, expect, it } from "vitest";

import type { JobInfo } from "../generated/api";
import {
  ACTIVE_PAGE_SIZE,
  HISTORY_PAGE_SIZE,
  MAX_QUEUE_WINDOW_LEN,
  hasMore,
  loadedOfTotalText,
  mergeQueueWindowPage,
} from "./drawerPaging";

function job(id: number): JobInfo {
  return {
    id,
    verb: "copy",
    state: "Running",
    progress: { items_done: 0, items_total: 0, bytes_done: 0, bytes_total: 0 },
    generation: 1,
    failure_count: 0,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
  };
}

describe("page sizes — bounded well under the API's 128-row cap", () => {
  it("Active and History pages both stay under MAX_QUEUE_WINDOW_LEN", () => {
    expect(ACTIVE_PAGE_SIZE).toBeLessThanOrEqual(MAX_QUEUE_WINDOW_LEN);
    expect(HISTORY_PAGE_SIZE).toBeLessThanOrEqual(MAX_QUEUE_WINDOW_LEN);
    expect(MAX_QUEUE_WINDOW_LEN).toBe(128);
  });

  it("neither page size is zero or negative", () => {
    expect(ACTIVE_PAGE_SIZE).toBeGreaterThan(0);
    expect(HISTORY_PAGE_SIZE).toBeGreaterThan(0);
  });
});

describe("mergeQueueWindowPage — bounded pagination, not 'latest N treated as the whole queue'", () => {
  it("a first page at offset 0 becomes the loaded set", () => {
    const state = mergeQueueWindowPage(
      { jobs: [], total: 0 },
      { jobs: [job(1), job(2)], offset: 0, total: 5 },
    );
    expect(state.jobs.map((j) => j.id)).toEqual([1, 2]);
    expect(state.total).toBe(5);
  });

  it("a second page appends after the first rather than replacing it", () => {
    const first = mergeQueueWindowPage(
      { jobs: [], total: 0 },
      { jobs: [job(1), job(2)], offset: 0, total: 5 },
    );
    const second = mergeQueueWindowPage(first, { jobs: [job(3), job(4)], offset: 2, total: 5 });
    expect(second.jobs.map((j) => j.id)).toEqual([1, 2, 3, 4]);
    expect(second.total).toBe(5);
  });

  it("drops a page that would start past the loaded rows instead of leaving a gap", () => {
    const loaded = { jobs: [job(1), job(2)], total: 9 };
    expect(mergeQueueWindowPage(loaded, { jobs: [job(5), job(6)], offset: 4, total: 9 })).toBe(loaded);
  });

  it("a fresh offset-0 page (reopen/regroup) replaces the loaded set rather than accumulating stale rows", () => {
    const first = mergeQueueWindowPage(
      { jobs: [], total: 0 },
      { jobs: [job(1), job(2), job(3)], offset: 0, total: 3 },
    );
    // Job 2 completed and left Active; a fresh page 0 fetch reflects that.
    const refreshed = mergeQueueWindowPage(first, { jobs: [job(1), job(3)], offset: 0, total: 2 });
    expect(refreshed.jobs.map((j) => j.id)).toEqual([1, 3]);
    expect(refreshed.total).toBe(2);
  });
});

describe("loadedOfTotalText / hasMore — the visible loaded/total count", () => {
  it("reports a partial load", () => {
    const state = { jobs: [job(1), job(2)], total: 5 };
    expect(loadedOfTotalText(state)).toBe("2 of 5 loaded");
    expect(hasMore(state)).toBe(true);
  });

  it("reports a fully-loaded set without an 'of' fraction", () => {
    const state = { jobs: [job(1), job(2)], total: 2 };
    expect(loadedOfTotalText(state)).toBe("2 loaded");
    expect(hasMore(state)).toBe(false);
  });

  it("reports zero honestly, not as a fraction of nothing", () => {
    const state = { jobs: [], total: 0 };
    expect(loadedOfTotalText(state)).toBe("0 loaded");
    expect(hasMore(state)).toBe(false);
  });
});
