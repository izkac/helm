import { describe, expect, it } from "vitest";

import type { JobInfo, JobState } from "../generated/api";
import { splitQueue } from "./queueOrdering";

/**
 * Group 1 red test for workspace-operations-redesign task 1.2, regression 1
 * ("History cannot bury active work") — see
 * `openspec/changes/workspace-operations-redesign/specs/queue-ui/spec.md`,
 * "Current work is not buried by history".
 *
 * `queueOrdering.ts` does not exist yet; group 4 (task 4.3) makes this pass.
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

const TERMINAL_STATES: JobState[] = [
  "Completed",
  "CompletedWithErrors",
  "Failed",
  "Cancelled",
];

/** `count` terminal jobs, cycling through the mix of terminal states. */
function terminalJobs(count: number): JobInfo[] {
  return Array.from({ length: count }, (_, i) => {
    // `noUncheckedIndexedAccess` types an index read as possibly-undefined even
    // though the modulo makes it in-range. Assert rather than default: a silent
    // fallback would quietly stop cycling through the terminal states, which is
    // the one property this fixture exists to provide.
    const state = TERMINAL_STATES[i % TERMINAL_STATES.length];
    if (!state) throw new Error("TERMINAL_STATES must not be empty");
    return job(state);
  });
}

describe("splitQueue — history cannot bury active work", () => {
  it("keeps exactly the unfinished jobs in Active when 100 terminal jobs precede them", () => {
    // Mirrors the reported bug: `Query::Jobs` returns oldest-first, so the
    // terminal jobs sit earlier in the array than the still-unfinished ones.
    const history = terminalJobs(100);
    const running = job("Running");
    const queued = job("Queued");
    const jobs = [...history, running, queued];

    const { active } = splitQueue(jobs);

    const activeIds = active.map((j) => j.id).sort((a, b) => a - b);
    const expectedIds = [running.id, queued.id].sort((a, b) => a - b);
    expect(activeIds).toEqual(expectedIds);

    const historyIds = new Set(history.map((j) => j.id));
    for (const activeJob of active) {
      expect(historyIds.has(activeJob.id), `terminal job ${activeJob.id} leaked into Active`).toBe(
        false,
      );
    }
  });

  it("has an Active length independent of how many history rows exist", () => {
    const unfinishedStates: JobState[] = ["Running", "Queued"];

    const small = [...terminalJobs(5), ...unfinishedStates.map((s) => job(s))];
    const large = [...terminalJobs(150), ...unfinishedStates.map((s) => job(s))];

    const smallSplit = splitQueue(small);
    const largeSplit = splitQueue(large);

    expect(smallSplit.active).toHaveLength(unfinishedStates.length);
    expect(largeSplit.active).toHaveLength(unfinishedStates.length);
    expect(smallSplit.active).toHaveLength(largeSplit.active.length);
  });

  it("orders Active by awaiting-decision, recovered, running, paused, then queued, keeping submission order within a group", () => {
    // Submitted in this order — deliberately out of the priority order so a
    // naive "keep input order" implementation fails this test.
    const queuedFirst = job("Queued");
    const pausedFirst = job("Paused");
    const runningFirst = job("Running");
    const recoveredFirst = job("Queued", { awaiting_resume: true });
    const awaitingFirst = job("AwaitingDecision");
    // A second entry per group, submitted after the first, to prove
    // within-group order is the stable submission order, not id order.
    const queuedSecond = job("Queued");
    const runningSecond = job("Running");

    const { active } = splitQueue([
      queuedFirst,
      pausedFirst,
      runningFirst,
      recoveredFirst,
      awaitingFirst,
      queuedSecond,
      runningSecond,
    ]);

    expect(active.map((j) => j.id)).toEqual([
      awaitingFirst.id,
      recoveredFirst.id,
      runningFirst.id,
      runningSecond.id,
      pausedFirst.id,
      queuedFirst.id,
      queuedSecond.id,
    ]);
  });

  it("orders History with the newest terminal job first", () => {
    // Built oldest-first, the order `Query::Jobs` returns.
    const oldest = job("Completed");
    const middle = job("Failed");
    const newest = job("Cancelled");

    const { history } = splitQueue([oldest, middle, newest]);

    expect(history.map((j) => j.id)).toEqual([newest.id, middle.id, oldest.id]);
  });
});
