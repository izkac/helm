import { describe, expect, it } from "vitest";

import type { JobInfo, JobState } from "../generated/api";
import { controlsForState } from "./controls";
import { activityStripTarget } from "./activityStripTargeting";

function job(id: number, state: JobState, extras: Partial<JobInfo> = {}): JobInfo {
  return {
    id,
    verb: "copy",
    state,
    progress: { items_done: 2, items_total: 10, bytes_done: 100, bytes_total: 500 },
    generation: 1,
    failure_count: 0,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
    ...extras,
  };
}

/**
 * Group 1 red tests for "single-versus-multiple-job action targeting"
 * (workspace-shell-redesign tasks.md 1.2, item 5). Expected controls come
 * from the existing, already-tested `controlsForState` (`controls.ts`), not
 * a hardcoded list — if that function's contract ever changes, this test
 * changes with it instead of silently drifting.
 */
describe("activityStripTarget — single vs multiple active jobs", () => {
  it("is idle when no job is active", () => {
    const jobs = [job(1, "Completed"), job(2, "Cancelled")];
    expect(activityStripTarget(jobs)).toEqual({ kind: "idle" });
  });

  it("addresses controls to the one active job's opaque id, not just jobs[0]", () => {
    // A terminal job sits first with a *different* id, so an implementation
    // that naively picks the first entry (rather than the only active one)
    // fails this test.
    const jobs = [job(99, "Completed"), job(7, "Paused")];
    const target = activityStripTarget(jobs);
    expect(target).toEqual({
      kind: "single",
      jobId: 7,
      controls: controlsForState("Paused"),
    });
  });

  it("shows aggregate progress with no per-job controls when two jobs are active", () => {
    const jobs = [job(1, "Running"), job(2, "Paused")];
    const target = activityStripTarget(jobs);
    expect(target).toEqual({ kind: "aggregate", activeCount: 2 });
    // No unaddressed global control: the aggregate variant cannot carry a
    // `controls`/`jobId` field at all (see ActivityStripTarget's union).
    expect("controls" in target).toBe(false);
    expect("jobId" in target).toBe(false);
  });

  it("still aggregates with three or more active jobs", () => {
    const jobs = [job(1, "Running"), job(2, "Paused"), job(3, "Queued")];
    expect(activityStripTarget(jobs)).toEqual({ kind: "aggregate", activeCount: 3 });
  });
});
