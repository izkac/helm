import { describe, expect, it } from "vitest";

import { aggregateProgress, isActiveJob } from "./aggregate";
import type { JobInfo, JobProgress, JobState } from "../generated/api";

function progress(partial: Partial<JobProgress> = {}): JobProgress {
  return {
    items_done: 0,
    items_total: 0,
    bytes_done: 0,
    bytes_total: 0,
    ...partial,
  };
}

function job(partial: Partial<JobInfo> & Pick<JobInfo, "id" | "state">): JobInfo {
  return {
    verb: "copy",
    progress: progress(),
    generation: 1,
    failure_count: 0,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
    ...partial,
  };
}

describe("which jobs contribute to the strip", () => {
  it("treats non-terminal states as active", () => {
    const active: JobState[] = ["Queued", "Running", "Paused", "AwaitingDecision"];
    for (const state of active) {
      expect(isActiveJob(state)).toBe(true);
    }
  });

  it("excludes terminal states", () => {
    const terminal: JobState[] = ["Completed", "CompletedWithErrors", "Failed", "Cancelled"];
    for (const state of terminal) {
      expect(isActiveJob(state)).toBe(false);
    }
  });
});

describe("aggregateProgress", () => {
  it("is idle when every job is terminal", () => {
    const jobs = [
      job({ id: 1, state: "Completed", progress: progress({ bytes_done: 100, bytes_total: 100 }) }),
      job({ id: 2, state: "Failed", progress: progress({ bytes_done: 10, bytes_total: 50 }) }),
    ];
    expect(aggregateProgress(jobs)).toEqual({ kind: "idle" });
  });

  it("sums byte progress across active jobs when every active job has a known byte total", () => {
    const jobs = [
      job({
        id: 1,
        state: "Running",
        progress: progress({ bytes_done: 25, bytes_total: 100, items_done: 1, items_total: 4 }),
      }),
      job({
        id: 2,
        state: "Paused",
        progress: progress({ bytes_done: 50, bytes_total: 100, items_done: 2, items_total: 4 }),
      }),
    ];
    const expectedDone = jobs.reduce((sum, j) => sum + j.progress.bytes_done, 0);
    const expectedTotal = jobs.reduce((sum, j) => sum + j.progress.bytes_total, 0);

    expect(aggregateProgress(jobs)).toEqual({
      kind: "bytes",
      done: expectedDone,
      total: expectedTotal,
    });
  });

  it("ignores terminal jobs when summing active progress", () => {
    const running = job({
      id: 2,
      state: "Running",
      progress: progress({ bytes_done: 40, bytes_total: 80, items_done: 2, items_total: 4 }),
    });
    const jobs = [
      job({
        id: 1,
        state: "Completed",
        progress: progress({ bytes_done: 999, bytes_total: 999, items_done: 99, items_total: 99 }),
      }),
      running,
    ];

    expect(aggregateProgress(jobs)).toEqual({
      kind: "bytes",
      done: running.progress.bytes_done,
      total: running.progress.bytes_total,
    });
  });

  it("falls back to item progress when any active job lacks a byte total", () => {
    const jobs = [
      job({
        id: 1,
        state: "Running",
        progress: progress({ bytes_done: 25, bytes_total: 100, items_done: 3, items_total: 10 }),
      }),
      job({
        id: 2,
        state: "Queued",
        progress: progress({ bytes_done: 0, bytes_total: 0, items_done: 1, items_total: 5 }),
      }),
    ];
    const active = jobs.filter((j) => isActiveJob(j.state));
    const expectedDone = active.reduce((sum, j) => sum + j.progress.items_done, 0);
    const expectedTotal = active.reduce((sum, j) => sum + j.progress.items_total, 0);

    expect(aggregateProgress(jobs)).toEqual({
      kind: "items",
      done: expectedDone,
      total: expectedTotal,
    });
  });

  it("is indeterminate when active jobs have no meaningful denominator", () => {
    const jobs = [
      job({
        id: 1,
        state: "Running",
        progress: progress({ bytes_done: 10, bytes_total: 0, items_done: 2, items_total: 0 }),
      }),
    ];
    expect(aggregateProgress(jobs)).toEqual({ kind: "indeterminate" });
  });

  it("does not report zero-percent or complete when the denominator is unknown", () => {
    const jobs = [
      job({ id: 1, state: "Running", progress: progress() }),
      job({ id: 2, state: "Queued", progress: progress({ items_done: 0, items_total: 0 }) }),
    ];
    const result = aggregateProgress(jobs);
    expect(result.kind).toBe("indeterminate");
    expect(result).not.toEqual({ kind: "bytes", done: 0, total: 0 });
    expect(result).not.toEqual({ kind: "items", done: 0, total: 0 });
  });
});
