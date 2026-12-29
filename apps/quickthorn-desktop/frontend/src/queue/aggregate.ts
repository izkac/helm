/**
 * Client-side queue progress aggregate.
 *
 * Progress for the strip is derived from `Query::Jobs` results — never from
 * `JobUpdated` payloads. Active jobs contribute; terminal jobs do not.
 */
import type { JobInfo, JobState } from "../generated/api";
import { processedBytes } from "./bandText";

/** Strip state derived from current job summaries. */
export type AggregateProgress =
  | { kind: "idle" }
  | { kind: "bytes"; done: number; total: number }
  | { kind: "items"; done: number; total: number }
  | { kind: "indeterminate" };

const TERMINAL: ReadonlySet<JobState> = new Set([
  "Completed",
  "CompletedWithErrors",
  "Failed",
  "Cancelled",
]);

/** True while the job can still move on its own or wait for the user. */
export function isActiveJob(state: JobState): boolean {
  return !TERMINAL.has(state);
}

function hasByteTotal(job: JobInfo): boolean {
  return job.progress.bytes_total > 0 && processedBytes(job) != null;
}

function hasItemTotal(job: JobInfo): boolean {
  return job.progress.items_total > 0;
}

/**
 * Aggregate progress for the always-on strip.
 *
 * Prefer bytes when every active job reports a known byte total; otherwise
 * items when every active job reports a known item total; otherwise
 * indeterminate — never zero-percent or complete from a missing denominator.
 */
export function aggregateProgress(jobs: readonly JobInfo[]): AggregateProgress {
  const active = jobs.filter((j) => isActiveJob(j.state));
  if (active.length === 0) {
    return { kind: "idle" };
  }

  if (active.every(hasByteTotal)) {
    return {
      kind: "bytes",
      done: active.reduce((sum, j) => sum + (processedBytes(j) ?? 0), 0),
      total: active.reduce((sum, j) => sum + j.progress.bytes_total, 0),
    };
  }

  if (active.every(hasItemTotal)) {
    return {
      kind: "items",
      done: active.reduce((sum, j) => sum + j.progress.items_done, 0),
      total: active.reduce((sum, j) => sum + j.progress.items_total, 0),
    };
  }

  return { kind: "indeterminate" };
}
