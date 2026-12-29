/**
 * Which of the closed activity band's four presentations applies, purely from
 * job counts and — for "many" — which single job is featured.
 *
 * OPERATIONS.md, "Closed activity band": idle (0 unfinished), single (1),
 * two (2, both individually addressed), many (3+, one featured operation plus
 * state counts). "Active"/"unfinished" is `isActiveJob` from `aggregate.ts` —
 * paused, recovered and awaiting-decision jobs all count.
 *
 * `many`'s featured-job priority is attention (awaiting decision) -> running
 * -> paused-or-recovered -> next queued (earliest submitted). This is a
 * *different* priority from `queueOrdering.ts`'s Active-list order, which
 * puts a recovered job above a running one — the two come from separate
 * requirements (task 1's reviewer confirmed both tests keep them distinct)
 * and must not be collapsed into one rule.
 *
 * The engine's `Query::QueueSummary.featured` is computed with this same
 * priority (see `store.ts` / `ActivityRow.tsx` doc comments for which one a
 * caller reads as authoritative at runtime); this module stays the pinned,
 * independently testable model of that rule.
 */
import type { JobInfo } from "../generated/api";
import { isActiveJob } from "./aggregate";

export type BandMode =
  | { kind: "idle" }
  | { kind: "single"; jobId: number }
  | { kind: "two"; jobIds: [number, number] }
  | { kind: "many"; featuredJobId: number };

/** "many" featured-job group rank; lower wins. Ties go to earliest submission. */
function featuredRank(job: JobInfo): number {
  if (job.state === "AwaitingDecision") return 0;
  if (job.state === "Running") return 1;
  if (job.state === "Paused" || (job.state === "Queued" && job.awaiting_resume)) return 2;
  // Plain Queued (not awaiting resume) — "the next queued job".
  return 3;
}

/** `active` must be non-empty; callers only reach this for the "many" branch. */
function pickFeatured(active: readonly JobInfo[]): number {
  const best = active.reduce((leader, job) =>
    featuredRank(job) < featuredRank(leader) ? job : leader,
  );
  return best.id;
}

export function bandMode(jobs: readonly JobInfo[]): BandMode {
  const active = jobs.filter((job) => isActiveJob(job.state));

  if (active.length === 0) return { kind: "idle" };
  if (active.length === 1) return { kind: "single", jobId: active[0]!.id };
  if (active.length === 2) return { kind: "two", jobIds: [active[0]!.id, active[1]!.id] };
  return { kind: "many", featuredJobId: pickFeatured(active) };
}
