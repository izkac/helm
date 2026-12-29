/**
 * Split the flat `Query::Jobs` list into Active and History, in the order the
 * expanded queue drawer presents them (OPERATIONS.md "Expanded queue").
 *
 * `Query::Jobs` returns jobs oldest-first with no regard for state, so a long
 * session's terminal jobs sit ahead of the still-unfinished ones in the raw
 * array (the reported "History cannot bury active work" bug). This module is
 * the one place that reorders for both halves of the drawer.
 *
 * Active priority: awaiting-decision -> recovered-awaiting-resume -> running
 * -> paused -> queued, stable input order within a group. This is a
 * *different* priority from `bandMode`'s "many" featured-job rule (which puts
 * running above paused-or-recovered) — the two are deliberately not unified,
 * see both modules' doc comments.
 *
 * History is newest-terminal-first: `Query::Jobs`' oldest-first order reversed
 * over the terminal subset only.
 */
import type { JobInfo } from "../generated/api";
import { isActiveJob } from "./aggregate";

export interface SplitQueue {
  active: JobInfo[];
  history: JobInfo[];
}

/** Active-list group rank; lower sorts earlier. Terminal jobs never reach this. */
function activeRank(job: JobInfo): number {
  if (job.state === "AwaitingDecision") return 0;
  if (job.state === "Queued" && job.awaiting_resume) return 1;
  if (job.state === "Running") return 2;
  if (job.state === "Paused") return 3;
  // Plain Queued (not awaiting resume).
  return 4;
}

export function splitQueue(jobs: readonly JobInfo[]): SplitQueue {
  const active = jobs
    .filter((job) => isActiveJob(job.state))
    // `Array.prototype.sort` is stable (ES2019+): jobs tied on `activeRank`
    // keep their relative position, including moves in an Active window.
    .slice()
    .sort((a, b) => activeRank(a) - activeRank(b));

  const history = jobs.filter((job) => !isActiveJob(job.state)).slice().reverse();

  return { active, history };
}
