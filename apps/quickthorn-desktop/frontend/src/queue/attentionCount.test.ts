import { describe, expect, it } from "vitest";

import type { JobInfo, QueueSummary } from "../generated/api";
import { attentionCount, firstAttentionJobId } from "./attentionCount";

function job(id: number, state: JobInfo["state"], failure_count = 0): JobInfo {
  return {
    id,
    verb: "copy",
    state,
    progress: { items_done: 0, items_total: 0, bytes_done: 0, bytes_total: 0 },
    generation: 1,
    failure_count,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
  };
}

function summary(partial: Partial<QueueSummary> = {}): QueueSummary {
  return {
    counts: {
      queued: 0,
      running: 0,
      paused: 0,
      awaiting_decision: 0,
      completed: 0,
      completed_with_errors: 0,
      failed: 0,
      cancelled: 0,
    },
    active_total: 0,
    history_total: 0,
    featured: [],
    unreviewed_issue_total: 0,
    order_generation: 1,
    ...partial,
  };
}

describe("attentionCount — exact for awaiting-decision jobs", () => {
  it("is zero with nothing to review", () => {
    expect(attentionCount(summary())).toBe(0);
  });

  it("counts every awaiting-decision job exactly, straight from QueueSummary.counts", () => {
    const s = summary({ counts: { ...summary().counts, awaiting_decision: 3 } });
    expect(attentionCount(s)).toBe(3);
  });
});

describe("attentionCount — terminal unreviewed issues, exact from QueueSummary.unreviewed_issue_total", () => {
  it("adds the wire's exact unreviewed-issue total, not a jobs/featured-derived guess", () => {
    const s = summary({ featured: [9], unreviewed_issue_total: 1 });
    expect(attentionCount(s)).toBe(1);
  });

  it("is zero when the wire reports no unreviewed issues, even if featured names a running fallback job", () => {
    // featured names the "many" band's featured job even with nothing to
    // review — a plain running fallback must not inflate the count, and
    // `unreviewed_issue_total` (not `featured`) is what says so now.
    const s = summary({ featured: [9], unreviewed_issue_total: 0 });
    expect(attentionCount(s)).toBe(0);
  });

  it("adds both awaiting-decision (via counts) and unreviewed_issue_total together", () => {
    const s = summary({
      counts: { ...summary().counts, awaiting_decision: 2 },
      featured: [9],
      unreviewed_issue_total: 1,
    });
    expect(attentionCount(s)).toBe(3);
  });

  /**
   * The regression this gap exists to close: `featured` is capped at two
   * ids (shared with the band's featured-row duty), so deriving the count
   * from `featured` membership undercounts once a third terminal job has
   * unreviewed issues. `unreviewed_issue_total` is engine-computed with the
   * exact same predicate `Engine::has_unreviewed_issues` uses (task 2.7's
   * `unreviewed_issues`), unbounded by that cap — see
   * `quickthorn_ops::engine::queue_summary_unreviewed_issue_total_counts_every_unreviewed_terminal_job_past_the_featured_cap`
   * for the engine-side proof of the same fact.
   */
  it("counts every unreviewed terminal job exactly, including the third one featured has no room to name", () => {
    const s = summary({ featured: [9, 10], unreviewed_issue_total: 3 });
    expect(attentionCount(s)).toBe(3);
  });
});

describe("firstAttentionJobId — 'opening from the attention summary reveals the first relevant job'", () => {
  it("is undefined when nothing needs attention", () => {
    const jobs = [job(1, "Running")];
    const s = summary({ featured: [1] });
    expect(firstAttentionJobId(s, jobs)).toBeUndefined();
  });

  it("names the awaiting-decision job even though counts (not featured) is what proved it exists", () => {
    const jobs = [job(5, "AwaitingDecision")];
    const s = summary({
      counts: { ...summary().counts, awaiting_decision: 1 },
      featured: [5],
    });
    expect(firstAttentionJobId(s, jobs)).toBe(5);
  });

  it("names the terminal-unreviewed job, skipping a non-attention id ahead of it in featured", () => {
    const jobs = [job(1, "Running"), job(2, "Failed", 1)];
    const s = summary({ featured: [1, 2], unreviewed_issue_total: 1 });
    expect(firstAttentionJobId(s, jobs)).toBe(2);
  });
});
