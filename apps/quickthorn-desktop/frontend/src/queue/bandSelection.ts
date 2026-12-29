/**
 * Which job(s) the closed activity band shows, read from the engine's
 * `Query::QueueSummary` — the authoritative digest Group 3 added
 * (`quickthorn_ops::QueueSummary`).
 *
 * This is the runtime counterpart of `bandMode.ts`'s pure, job-list model:
 * the *engine* computes `active_total` and `featured` with the identical
 * priority `bandMode`/`featuredRank` implements (`quickthorn_ops::engine`'s
 * `active_rank`/`featured_rank`, verified against this session's read of
 * that source). **The engine is the runtime authority** — this module reads
 * `featured`/`active_total` directly rather than recomputing a target from a
 * full job list, so there is exactly one live copy of "which job is
 * featured" driving the band. `bandMode.ts` stays the independently-tested
 * pinned model of the same rule (see its own doc comment); nothing at
 * runtime calls both for the same decision.
 *
 * `featured` also carries a *terminal* job id when idle: `active_total`
 * can be 0 while `featured` still names a job whose issues this session has
 * not acknowledged (`quickthorn_ops::engine::unreviewed_issues`) — OPERATIONS.md's
 * "Retain a visible issue summary when failures remain unreviewed". This
 * module surfaces that as `{ kind: "idle", issueJobId }`.
 */
import type { QueueSummary } from "../generated/api";

export type BandSelection =
  | { kind: "idle"; issueJobId?: number }
  | { kind: "single"; jobId: number }
  | { kind: "two"; jobIds: [number, number] }
  | { kind: "many"; featuredJobId: number };

/**
 * Which job id(s) the band needs `Query::TransferDetail` for — single mode's
 * one job, both of a two-mode band's jobs (task 4.1 fix brief, gap 1: a
 * two-mode running row needs measured speed/ETA same as single, not only the
 * lone single-mode job), or many mode's one featured job (task 8.1: the
 * featured row needs the same prose title — `operationTitle.ts` — every
 * other row already gets; the queued jobs behind it are never fetched).
 * Idle needs none — a terminal job has no live transfer to observe. Every
 * branch names at most one job, so this stays bounded at two overall —
 * never one fetch per queued job.
 */
export function transferDetailIds(selection: BandSelection): number[] {
  switch (selection.kind) {
    case "single":
      return [selection.jobId];
    case "two":
      return selection.jobIds;
    case "many":
      return [selection.featuredJobId];
    case "idle":
      return [];
  }
}

export function bandSelectionFromSummary(summary: QueueSummary): BandSelection {
  const { active_total, featured } = summary;

  if (active_total <= 0) {
    return featured.length > 0 ? { kind: "idle", issueJobId: featured[0] } : { kind: "idle" };
  }

  if (active_total === 1) {
    const jobId = featured[0];
    if (jobId === undefined) {
      throw new Error("QueueSummary: active_total is 1 but featured named no job");
    }
    return { kind: "single", jobId };
  }

  if (active_total === 2) {
    const [a, b] = featured;
    if (a === undefined || b === undefined) {
      throw new Error("QueueSummary: active_total is 2 but featured named fewer than two jobs");
    }
    return { kind: "two", jobIds: [a, b] };
  }

  const featuredJobId = featured[0];
  if (featuredJobId === undefined) {
    throw new Error(`QueueSummary: active_total is ${active_total} but featured named no job`);
  }
  return { kind: "many", featuredJobId };
}
