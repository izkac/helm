import { describe, expect, it } from "vitest";

import type { QueueSummary, QueueStateCounts } from "../generated/api";
import { bandSelectionFromSummary, transferDetailIds } from "./bandSelection";

function counts(partial: Partial<QueueStateCounts> = {}): QueueStateCounts {
  return {
    queued: 0,
    running: 0,
    paused: 0,
    awaiting_decision: 0,
    completed: 0,
    completed_with_errors: 0,
    failed: 0,
    cancelled: 0,
    ...partial,
  };
}

function summary(partial: Partial<QueueSummary>): QueueSummary {
  return {
    counts: counts(),
    active_total: 0,
    history_total: 0,
    featured: [],
    unreviewed_issue_total: 0,
    order_generation: 1,
    ...partial,
  };
}

describe("bandSelectionFromSummary — mode and target from authoritative counts", () => {
  it("is idle with no unreviewed issue when active_total is 0 and featured is empty", () => {
    expect(bandSelectionFromSummary(summary({ active_total: 0, featured: [] }))).toEqual({
      kind: "idle",
    });
  });

  it("is idle with an issue job when active_total is 0 but featured names a terminal job", () => {
    // active_total 0 + a non-empty featured list only happens for a terminal
    // job with unreviewed issues (quickthorn_ops::engine::unreviewed_issues).
    expect(bandSelectionFromSummary(summary({ active_total: 0, featured: [42] }))).toEqual({
      kind: "idle",
      issueJobId: 42,
    });
  });

  it("is single, addressing featured[0], when active_total is 1", () => {
    expect(bandSelectionFromSummary(summary({ active_total: 1, featured: [7] }))).toEqual({
      kind: "single",
      jobId: 7,
    });
  });

  it("is two, addressing both featured ids in order, when active_total is 2", () => {
    expect(bandSelectionFromSummary(summary({ active_total: 2, featured: [3, 9] }))).toEqual({
      kind: "two",
      jobIds: [3, 9],
    });
  });

  it("is many, addressing only featured[0], when active_total is 3 or more", () => {
    expect(bandSelectionFromSummary(summary({ active_total: 5, featured: [11] }))).toEqual({
      kind: "many",
      featuredJobId: 11,
    });
  });

  it("throws rather than silently addressing no job when active_total 1 disagrees with featured", () => {
    expect(() => bandSelectionFromSummary(summary({ active_total: 1, featured: [] }))).toThrow();
  });

  it("throws rather than silently dropping a row when active_total 2 disagrees with featured", () => {
    expect(() => bandSelectionFromSummary(summary({ active_total: 2, featured: [4] }))).toThrow();
  });

  it("throws rather than silently addressing no job when active_total 3+ disagrees with featured", () => {
    expect(() => bandSelectionFromSummary(summary({ active_total: 3, featured: [] }))).toThrow();
  });
});

describe("transferDetailIds — which job(s) the band needs Query::TransferDetail for", () => {
  it("is empty when idle — no addressed job to fetch", () => {
    expect(transferDetailIds({ kind: "idle" })).toEqual([]);
  });

  it("is empty when idle with an unreviewed issue job — terminal jobs have no live transfer to observe", () => {
    expect(transferDetailIds({ kind: "idle", issueJobId: 42 })).toEqual([]);
  });

  it("names the one single-mode job", () => {
    expect(transferDetailIds({ kind: "single", jobId: 7 })).toEqual([7]);
  });

  it("names both two-mode jobs — gap: two-mode rows need measured speed/ETA same as single", () => {
    expect(transferDetailIds({ kind: "two", jobIds: [3, 9] })).toEqual([3, 9]);
  });

  it("names only the many-mode featured job — never the queued jobs behind it (task 8.1)", () => {
    expect(transferDetailIds({ kind: "many", featuredJobId: 11 })).toEqual([11]);
  });

  it("many-mode's one id differs per featured job — not a stray constant", () => {
    expect(transferDetailIds({ kind: "many", featuredJobId: 11 })).not.toEqual(
      transferDetailIds({ kind: "many", featuredJobId: 12 }),
    );
  });

  it("never names more than two ids for any selection — the band's fetch bound", () => {
    for (const selection of [
      { kind: "idle" as const },
      { kind: "single" as const, jobId: 1 },
      { kind: "two" as const, jobIds: [1, 2] as [number, number] },
      { kind: "many" as const, featuredJobId: 1 },
    ]) {
      expect(transferDetailIds(selection).length).toBeLessThanOrEqual(2);
    }
  });
});
