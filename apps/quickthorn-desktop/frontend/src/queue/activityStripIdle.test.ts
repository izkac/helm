import { describe, expect, it } from "vitest";

import type { JobInfo, JobState } from "../generated/api";
import { activityStripTarget } from "./activityStripTargeting";
import { controlsForState } from "./controls";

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
 * The strip returns to idle once nothing is running — including after a job
 * has failed.
 *
 * This pins a behaviour that was briefly changed and then withdrawn. Terminal
 * `CompletedWithErrors` / `Failed` jobs were surfaced in the strip's `single`
 * state, to answer the group-02 review's point that queue-ui asks for errors to
 * "remain visible and actionable" while the strip reached them only through the
 * job panel. The final review found the cure worse than the complaint:
 *
 *   - `controlsForState("Failed")` is `[]`, so a hard failure drew a banner
 *     with nothing to click — visible, but not actionable;
 *   - `quickthorn-ops` never prunes terminal job records, so a single failure pinned
 *     the strip out of idle for the rest of the session, breaking queue-ui's
 *     "Idle state retains global access" scenario.
 *
 * The tests below are what stops that being reintroduced without the
 * acknowledgement path it needs first.
 */
describe("activityStripTarget — idle survives a failure", () => {
  it("is idle when the only jobs left have failed", () => {
    expect(activityStripTarget([job(9, "CompletedWithErrors")])).toEqual({ kind: "idle" });
    expect(activityStripTarget([job(8, "Failed")])).toEqual({ kind: "idle" });
  });

  it("is idle across every mix of terminal states", () => {
    const terminal: JobState[] = ["Completed", "CompletedWithErrors", "Failed", "Cancelled"];
    for (const state of terminal) {
      expect(
        activityStripTarget([job(1, "Completed"), job(2, state)]),
        `a terminal ${state} job must not pin the strip out of idle`,
      ).toEqual({ kind: "idle" });
    }
  });

  it("never addresses a job whose state has no controls to offer", () => {
    // The specific defect: `Failed` yields an empty control set, so addressing
    // it produced a permanent banner with nothing to click. Assert the rule
    // rather than the one state, so a future state with no controls cannot be
    // surfaced here by accident either.
    const states: JobState[] = [
      "Queued",
      "Running",
      "Paused",
      "AwaitingDecision",
      "Completed",
      "CompletedWithErrors",
      "Failed",
      "Cancelled",
    ];
    for (const state of states) {
      const target = activityStripTarget([job(5, state)]);
      if (target.kind !== "single") continue;
      expect(
        controlsForState(state, false).length,
        `the strip addresses a ${state} job but that state has no controls`,
      ).toBeGreaterThan(0);
    }
  });

  it("still shows a running job while one has failed earlier in the session", () => {
    expect(activityStripTarget([job(9, "CompletedWithErrors"), job(3, "Running")])).toEqual({
      kind: "single",
      jobId: 3,
      controls: controlsForState("Running"),
    });
  });
});
