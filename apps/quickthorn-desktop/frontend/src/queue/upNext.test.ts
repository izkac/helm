import { describe, expect, it } from "vitest";

import type { JobInfo, JobState } from "../generated/api";
import { upNextJobId } from "./upNext";

/**
 * Gap 2 (workspace-operations-redesign task 4.1 fix brief): "Queued · Up
 * next" must be derivable in single and two modes as well as many, from the
 * same authoritative Active ordering `queueOrdering.ts` mirrors from
 * `Engine::queue_window` (Active view: needs-decision, recovered-awaiting-
 * resume, running, paused, then queued in execution order). `Engine::
 * queue_window`'s queued group is sorted `(active_rank, id)`, and
 * `Engine::start_next`/`start_ready` pick the next job to run by scanning the
 * same `BTreeMap<u64, JobRecord>` in ascending id order for the first
 * `startable` (plain `Queued`, not `awaiting_resume`) record — so the first
 * plain-Queued job in Active order is not a guess, it is literally the job
 * the engine will start next.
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

describe("upNextJobId — the first plain-Queued job in Active order", () => {
  it("is undefined when nothing is queued", () => {
    const jobs = [job("Running"), job("Paused")];
    expect(upNextJobId(jobs)).toBeUndefined();
  });

  it("is undefined when the only queued job is a recovered job awaiting resume", () => {
    const recovered = job("Queued", { awaiting_resume: true });
    expect(upNextJobId([recovered])).toBeUndefined();
  });

  it("names the sole active job when it is the only one and is plainly Queued (single mode)", () => {
    const queued = job("Queued");
    expect(upNextJobId([queued])).toBe(queued.id);
  });

  it("names the earlier-submitted of two Queued jobs, not the later one (two mode)", () => {
    // `splitQueue` trusts the input array's order as submission order, same
    // as the real `Query::Jobs` result it is fed from in production — so the
    // earlier element wins a same-rank tie, not the lower job id.
    const first = job("Queued");
    const second = job("Queued");
    expect(upNextJobId([first, second])).toBe(first.id);
  });

  it("skips higher-priority active groups to find the first plain-Queued job (many mode)", () => {
    const awaiting = job("AwaitingDecision");
    const running = job("Running");
    const paused = job("Paused");
    const recoveredQueued = job("Queued", { awaiting_resume: true });
    const queued = job("Queued");
    expect(upNextJobId([awaiting, running, paused, recoveredQueued, queued])).toBe(queued.id);
  });

  it("is unaffected by terminal jobs anywhere in the input", () => {
    const done = job("Completed");
    const queued = job("Queued");
    expect(upNextJobId([done, queued])).toBe(queued.id);
  });
});
