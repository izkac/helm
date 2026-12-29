import { describe, expect, it } from "vitest";

import type { JobInfo, JobState } from "../generated/api";
import { bandMode } from "./bandMode";

/**
 * Group 1 red test for workspace-operations-redesign task 1.2, regression 2
 * ("Single / two / many band targeting") — see
 * `openspec/changes/workspace-operations-redesign/specs/queue-ui/spec.md`,
 * "Reference activity strip preserves truthful job controls" and the
 * coordinator's documented `many` priority: attention (awaiting decision) →
 * running → paused-or-recovered → next queued.
 *
 * `bandMode.ts` does not exist yet; group 4 (task 4.3) makes this pass. Do
 * not add production code here.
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

describe("bandMode — closed band mode from job counts", () => {
  it("is idle with zero unfinished jobs", () => {
    const jobs = [job("Completed"), job("Cancelled")];
    expect(bandMode(jobs)).toEqual({ kind: "idle" });
  });

  it("is single with one unfinished job, addressing that job's id", () => {
    const terminal = job("Completed");
    const running = job("Running");
    expect(bandMode([terminal, running])).toEqual({ kind: "single", jobId: running.id });
  });

  it("is two with two unfinished jobs, addressing both ids", () => {
    const a = job("Running");
    const b = job("Paused");
    const mode = bandMode([a, b]);
    expect(mode).toEqual({ kind: "two", jobIds: [a.id, b.id] });
  });

  it("is many with five unfinished jobs, naming exactly one featured job", () => {
    const jobs = [
      job("Queued"),
      job("Paused"),
      job("Running"),
      job("Queued", { awaiting_resume: true }),
      job("AwaitingDecision"),
    ];
    const mode = bandMode(jobs);
    expect(mode.kind).toBe("many");
    if (mode.kind === "many") {
      expect(typeof mode.featuredJobId).toBe("number");
    }
  });

  it("no mode exposes a control (a job id) without a job attached", () => {
    expect("jobId" in bandMode([])).toBe(false);
    expect("jobIds" in bandMode([])).toBe(false);
    expect("featuredJobId" in bandMode([])).toBe(false);
  });
});

describe("bandMode — many's featured-job priority", () => {
  it("a job awaiting a decision outranks a running one", () => {
    const running = job("Running");
    const awaiting = job("AwaitingDecision");
    const paused = job("Paused");
    const queued = job("Queued");

    const mode = bandMode([running, awaiting, paused, queued]);
    expect(mode).toEqual({ kind: "many", featuredJobId: awaiting.id });
  });

  it("a running job outranks paused-or-recovered work", () => {
    const paused = job("Paused");
    const recovered = job("Queued", { awaiting_resume: true });
    const running = job("Running");
    const queued = job("Queued");

    const mode = bandMode([paused, recovered, running, queued]);
    expect(mode).toEqual({ kind: "many", featuredJobId: running.id });
  });

  it("paused-or-recovered work outranks a plain queued job", () => {
    const queuedA = job("Queued");
    const queuedB = job("Queued");
    const paused = job("Paused");
    const queuedC = job("Queued");

    const mode = bandMode([queuedA, queuedB, paused, queuedC]);
    expect(mode).toEqual({ kind: "many", featuredJobId: paused.id });
  });

  it("falls back to the next queued job when nothing else is unfinished", () => {
    const first = job("Queued");
    const second = job("Queued");
    const third = job("Queued");

    const mode = bandMode([first, second, third]);
    expect(mode).toEqual({ kind: "many", featuredJobId: first.id });
  });
});
