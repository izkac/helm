/**
 * How many jobs currently need a look — the drawer header's "N needs
 * attention" summary (OPERATIONS.md "Expanded queue" / mockup's amber
 * "1 needs attention").
 *
 * Exact for both reasons a job can need attention, straight off the wire:
 * `QueueSummary.counts.awaiting_decision` counts every parked job (a
 * decision is by definition never "acknowledged away" —
 * `quickthorn_ops::engine::queue_summary` counts it unconditionally by state), and
 * `QueueSummary.unreviewed_issue_total` counts every terminal job with
 * unreviewed issues, computed engine-side with the identical predicate
 * `Engine::has_unreviewed_issues` answers per-job (task 2.7's
 * `unreviewed_issues`) — see `quickthorn_ops::engine::QueueSummary`'s own doc
 * comment.
 *
 * This used to be derived from `QueueSummary.featured`, which names *at
 * most two* ids total — shared with the band's single featured-row duty —
 * so deriving the terminal-issue count from featured membership undercounted
 * once a third job had unreviewed issues (a real, now-closed defect; see
 * `historyRow.ts`'s sibling fix for the other half of that gap). Reading
 * `unreviewed_issue_total` directly is exact regardless of how many
 * unreviewed terminal jobs exist, because the wire field itself is not
 * capped the way `featured` is.
 */
import type { JobInfo, QueueSummary } from "../generated/api";

export function attentionCount(summary: QueueSummary): number {
  return summary.counts.awaiting_decision + summary.unreviewed_issue_total;
}

/** The only two terminal states the engine ever grants unreviewed issues to (`quickthorn_ops::engine`'s `unreviewed_issues`: state is terminal AND `!failures.is_empty()`). Plain `Completed`/`Cancelled` never carry issues, so a featured id in one of those states is never an attention reason. */
function hasUnreviewedIssueShapedState(job: JobInfo): boolean {
  return (job.state === "CompletedWithErrors" || job.state === "Failed") && job.failure_count > 0;
}

/**
 * "Opening from the attention summary reveals the first relevant job"
 * (OPERATIONS.md). `featured` is already priority-ordered by the engine, so
 * its first id that genuinely needs attention (awaiting-decision, or a
 * terminal job the caller can see has unreviewed issues) is the right
 * target; `undefined` when nothing needs attention (a plain running/queued
 * fallback in `featured` must not be treated as a target here).
 *
 * Still reads `jobs` and `featured` — unlike {@link attentionCount}, this
 * answers *which* job, not *how many*, and `featured` (priority-ordered,
 * capped at two) remains the right source for that: the count can exceed
 * two, but the jump target only ever needs the first one, which `featured`
 * always has room to name (`quickthorn_ops::engine::queue_summary`'s own doc
 * comment on `featured`'s priority).
 */
export function firstAttentionJobId(summary: QueueSummary, jobs: readonly JobInfo[]): number | undefined {
  if (attentionCount(summary) === 0) return undefined;
  return summary.featured.find((id) => {
    const job = jobs.find((candidate) => candidate.id === id);
    return job !== undefined && (job.state === "AwaitingDecision" || hasUnreviewedIssueShapedState(job));
  });
}
