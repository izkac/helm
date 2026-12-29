import { describe, expect, it } from "vitest";

import type { ConflictDecision, JobInfo, JobState } from "../generated/api";
import {
  createConflictFocus,
  formatConflictBody,
  remainingParkedCount,
  resolveConflictCommand,
} from "./conflict";

function job(id: number, state: JobState, parked = false): JobInfo {
  return {
    id,
    verb: "copy",
    state,
    progress: { items_done: 0, items_total: 1, bytes_done: 0, bytes_total: 0 },
    generation: 1,
    failure_count: 0,
    skipped: 0,
    parked_on: parked
      ? {
          source: `/src/${id}.txt`,
          target: `/dst/${id}.txt`,
          existing_is_dir: false,
          existing_size: 1,
        }
      : null,
    awaiting_resume: false,
  };
}

describe("formatConflictBody", () => {
  it("names the item once and the folder it collides in (UX-25)", () => {
    expect(
      formatConflictBody({
        source: "/src/a.txt",
        target: "/dst/a.txt",
        existing_is_dir: false,
        existing_size: 9,
      }),
    ).toBe("An item named “a.txt” already exists in /dst.");
  });

  it("still describes destination-only parks", () => {
    expect(
      formatConflictBody({
        source: null,
        target: "/dst/new",
        existing_is_dir: true,
        existing_size: 0,
      }),
    ).toBe("A folder named “new” already exists in /dst.");
  });
});

describe("conflict focus — open / dismiss / resolve", () => {
  it("auto-opens the first job that newly enters AwaitingDecision", () => {
    const focus = createConflictFocus();
    focus.observe([job(1, "Running"), job(2, "Running")]);
    expect(focus.focusedId()).toBeNull();

    focus.observe([job(1, "Running"), job(2, "AwaitingDecision", true)]);
    expect(focus.focusedId()).toBe(2);
  });

  it("does not steal focus when a card is already open", () => {
    const focus = createConflictFocus();
    focus.observe([job(1, "AwaitingDecision", true)]);
    expect(focus.focusedId()).toBe(1);

    focus.observe([job(1, "AwaitingDecision", true), job(2, "AwaitingDecision", true)]);
    expect(focus.focusedId()).toBe(1);
  });

  it("dismiss without deciding clears focus and leaves the job parkable", () => {
    const focus = createConflictFocus();
    focus.observe([job(5, "AwaitingDecision", true)]);
    focus.dismiss();
    expect(focus.focusedId()).toBeNull();

    // Still parked — observe does not auto-reopen a dismissed job.
    focus.observe([job(5, "AwaitingDecision", true)]);
    expect(focus.focusedId()).toBeNull();
    expect(focus.canReopen(5)).toBe(true);
  });

  it("panel reopen focuses a dismissed parked job", () => {
    const focus = createConflictFocus();
    focus.observe([job(5, "AwaitingDecision", true)]);
    focus.dismiss();
    focus.reopen(5);
    expect(focus.focusedId()).toBe(5);
  });

  it("resolve clears focus for that job", () => {
    const focus = createConflictFocus();
    focus.observe([job(5, "AwaitingDecision", true)]);
    focus.clearAfterResolve(5);
    expect(focus.focusedId()).toBeNull();
  });

  it("auto-opens a sibling when the focused job leaves AwaitingDecision", () => {
    const focus = createConflictFocus();
    focus.observe([job(1, "AwaitingDecision", true), job(2, "AwaitingDecision", true)]);
    expect(focus.focusedId()).toBe(1);

    focus.observe([job(1, "Running"), job(2, "AwaitingDecision", true)]);
    expect(focus.focusedId()).toBe(2);
  });
});

describe("remainingParkedCount — panel badge", () => {
  it("counts parked jobs other than the focused card", () => {
    const jobs = [job(1, "AwaitingDecision", true), job(2, "AwaitingDecision", true)];
    expect(remainingParkedCount(jobs, 1)).toBe(1);
    expect(remainingParkedCount(jobs, null)).toBe(2);
  });
});

describe("resolveConflictCommand", () => {
  const decisions: ConflictDecision[] = ["Skip", "Overwrite", "Rename", "Fail"];

  it("maps every decision onto ResolveConflict", () => {
    for (const decision of decisions) {
      expect(resolveConflictCommand(9, decision, false)).toEqual({
        ResolveConflict: { job: 9, decision, apply_to_all: false },
      });
    }
  });

  it("carries apply-to-all as wire data", () => {
    expect(resolveConflictCommand(9, "Skip", true)).toEqual({
      ResolveConflict: { job: 9, decision: "Skip", apply_to_all: true },
    });
  });

  it("carries the rendered generation without changing legacy commands", () => {
    expect(resolveConflictCommand(9, "Overwrite", true, 37)).toEqual({
      ResolveConflict: { job: 9, decision: "Overwrite", apply_to_all: true, expected_generation: 37 },
    });
  });
});
