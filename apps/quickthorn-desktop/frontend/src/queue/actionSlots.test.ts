import { describe, expect, it } from "vitest";

import type { JobInfo, JobState } from "../generated/api";
import { actionSlots } from "./actionSlots";

/**
 * Group 1 red test for workspace-operations-redesign task 1.2, regression 3
 * ("Fixed action slots" — the "Missing Pause does not move Cancel"
 * scenario) — see
 * `openspec/changes/workspace-operations-redesign/specs/queue-ui/spec.md`,
 * "The job panel keeps every job controllable and inspectable".
 *
 * `actionSlots.ts` does not exist yet; group 4 (task 4.3) makes this pass.
 * Do not add production code here.
 */

let nextId = 1;

function job(state: JobState, extras: Partial<JobInfo> = {}): JobInfo {
  return {
    id: nextId++,
    verb: "copy",
    state,
    progress: { items_done: 1, items_total: 2, bytes_done: 10, bytes_total: 20 },
    generation: 1,
    failure_count: 0,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
    ...extras,
  };
}

describe("actionSlots — Missing Pause does not move Cancel", () => {
  it("gives adjacent Running and Queued rows three slots in the same order", () => {
    const running = job("Running");
    const queued = job("Queued");

    const runningSlots = actionSlots(running);
    const queuedSlots = actionSlots(queued);

    expect(runningSlots).toHaveLength(3);
    expect(queuedSlots).toHaveLength(3);

    // Slot 0 is Details for every job, regardless of state.
    expect(runningSlots[0].kind).toBe("details");
    expect(queuedSlots[0].kind).toBe("details");
  });

  it("leaves the queued row's middle slot empty rather than absent", () => {
    const queued = job("Queued");
    const slots = actionSlots(queued);

    expect(slots).toHaveLength(3);
    expect(slots[1]).toEqual({ kind: "empty" });
  });

  it("fills the running row's middle slot with Pause", () => {
    const running = job("Running");
    const slots = actionSlots(running);

    expect(slots[1]).toEqual({ kind: "pause", jobId: running.id });
  });

  // The three states whose middle slot the "Missing Pause does not move Cancel"
  // scenario does not name. Left unpinned, group 4 could put the wrong control
  // in the middle slot — or spell its kind differently from what the details
  // dialog (group 5) expects — and every other test here would still pass.
  it("fills the paused row's middle slot with Resume", () => {
    const paused = job("Paused");
    expect(actionSlots(paused)[1]).toEqual({ kind: "resume", jobId: paused.id });
  });

  it("fills an awaiting-decision row's middle slot with Review", () => {
    const parked = job("AwaitingDecision");
    expect(actionSlots(parked)[1]).toEqual({ kind: "review", jobId: parked.id });
  });

  it("uses the recovered resume kind for a queued job awaiting resume", () => {
    // A journal recovery reopens as Queued but must dispatch ResumeRecovered,
    // never ordinary resume — the distinction `controls.ts` already makes.
    const recovered = job("Queued", { awaiting_resume: true });
    expect(actionSlots(recovered)[1]).toEqual({
      kind: "resumeRecovered",
      jobId: recovered.id,
    });
  });

  it("puts Cancel at the same index for both rows", () => {
    const running = job("Running");
    const queued = job("Queued");

    const runningSlots = actionSlots(running);
    const queuedSlots = actionSlots(queued);

    expect(runningSlots[2]).toEqual({ kind: "cancel", jobId: running.id });
    expect(queuedSlots[2]).toEqual({ kind: "cancel", jobId: queued.id });
  });

  it("never offers an action slot without the job id it addresses", () => {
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
      const slots = actionSlots(job(state));
      expect(slots).toHaveLength(3);
      for (const slot of slots) {
        if (slot.kind === "details" || slot.kind === "empty") continue;
        expect(
          "jobId" in slot,
          `slot kind "${slot.kind}" for state "${state}" has no jobId`,
        ).toBe(true);
      }
    }
  });
});
