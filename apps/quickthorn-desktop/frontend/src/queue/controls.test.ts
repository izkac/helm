import { describe, expect, it } from "vitest";

import type { JobInfo, JobState } from "../generated/api";
import {
  commandForAction,
  controlsFor,
  destinationSummary,
  formatProgress,
  type JobAction,
} from "./controls";

function job(state: JobState, extras: Partial<JobInfo> = {}): JobInfo {
  return {
    id: 1,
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

describe("controlsFor — state-gated actions", () => {
  it("offers Pause and Cancel while Running", () => {
    expect(controlsFor(job("Running"))).toEqual(["pause", "cancel"]);
  });

  it("offers ordinary Resume and Cancel while Paused", () => {
    expect(controlsFor(job("Paused"))).toEqual(["resume", "cancel"]);
  });

  it("offers ResumeRecovered only for Queued jobs awaiting resume", () => {
    expect(controlsFor(job("Queued"))).toEqual(["cancel"]);
    expect(controlsFor(job("Queued", { awaiting_resume: true }))).toEqual([
      "resumeRecovered",
      "cancel",
    ]);
  });

  it("offers reopenConflict and Cancel while AwaitingDecision", () => {
    expect(controlsFor(job("AwaitingDecision"))).toEqual(["reopenConflict", "cancel"]);
  });

  it("offers showErrors for CompletedWithErrors, distinct from Completed", () => {
    expect(controlsFor(job("CompletedWithErrors"))).toEqual(["showErrors"]);
    expect(controlsFor(job("Completed"))).toEqual([]);
  });

  it("offers nothing for Failed or Cancelled", () => {
    expect(controlsFor(job("Failed"))).toEqual([]);
    expect(controlsFor(job("Cancelled"))).toEqual([]);
  });
});

describe("commandForAction — dispatch mapping", () => {
  it("maps pause / resume / resumeRecovered / cancel to wire commands", () => {
    const cases: Array<[JobAction, object]> = [
      ["pause", { PauseJob: { job: 7 } }],
      ["resume", { ResumeJob: { job: 7 } }],
      ["resumeRecovered", { ResumeRecovered: { job: 7 } }],
      ["cancel", { CancelJob: { job: 7 } }],
    ];
    for (const [action, expected] of cases) {
      expect(commandForAction(7, action)).toEqual(expected);
    }
  });

  it("does not invent a command for showErrors or reopenConflict", () => {
    expect(commandForAction(7, "showErrors")).toBeNull();
    expect(commandForAction(7, "reopenConflict")).toBeNull();
  });

  it("keeps every JobAction job-scoped — Stop retrying is attempt-addressed (StopRecoveryAttempt) and never enters this mapping", () => {
    const actions: JobAction[] = ["pause", "resume", "resumeRecovered", "cancel", "showErrors", "reopenConflict"];
    for (const action of actions) {
      expect(JSON.stringify(commandForAction(7, action))).not.toContain("StopRecoveryAttempt");
    }
    // A running job's per-job controls stay Pause/Cancel while it waits on a
    // reconnect: the shared Stop retrying control lives on the attempt, not here.
    expect(controlsFor(job("Running"))).toEqual(["pause", "cancel"]);
  });

  it("maps recovered Queued Resume to ResumeRecovered, not ResumeJob", () => {
    const action = controlsFor(job("Queued", { awaiting_resume: true })).find(
      (a) => a === "resumeRecovered",
    );
    expect(action).toBe("resumeRecovered");
    expect(commandForAction(3, action!)).toEqual({ ResumeRecovered: { job: 3 } });
    expect(commandForAction(3, "resume")).toEqual({ ResumeJob: { job: 3 } });
  });
});

describe("row presentation helpers", () => {
  it("summarises destination from parked_on when present", () => {
    expect(
      destinationSummary(
        job("AwaitingDecision", {
          parked_on: {
            source: "/src/a.txt",
            target: "/dst/a.txt",
            existing_is_dir: false,
            existing_size: 9,
          },
        }),
      ),
    ).toBe("/dst/a.txt");
  });

  it("uses an em dash when no destination is known on the wire", () => {
    expect(destinationSummary(job("Running"))).toBe("—");
  });

  it("formats item progress for the panel row", () => {
    expect(formatProgress(job("Running").progress)).toBe("2/10 items");
  });
});
