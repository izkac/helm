import { describe, expect, it } from "vitest";

import type { JobInfo } from "../generated/api";
import { isAttentionState } from "./attentionState";

function job(state: JobInfo["state"]): JobInfo {
  return {
    id: 1,
    verb: "copy",
    state,
    progress: { items_done: 0, items_total: 0, bytes_done: 0, bytes_total: 0 },
    generation: 1,
    failure_count: 0,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
  };
}

describe("isAttentionState — the shared band/drawer amber trigger", () => {
  it("is true for a job awaiting a decision", () => {
    expect(isAttentionState(job("AwaitingDecision"))).toBe(true);
  });

  it("is false for every other state", () => {
    const others: JobInfo["state"][] = [
      "Queued",
      "Running",
      "Paused",
      "Completed",
      "CompletedWithErrors",
      "Failed",
      "Cancelled",
    ];
    for (const state of others) {
      expect(isAttentionState(job(state))).toBe(false);
    }
  });
});
