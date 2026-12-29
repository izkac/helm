/**
 * Job-panel control gating and wire command mapping.
 *
 * Pure functions so Vitest (node) can lock the dispatch contract without a DOM.
 * Recovered abandoned jobs reopen as `Queued` — Resume must send
 * `ResumeRecovered`, never `ResumeJob` (paused only).
 */
import type { Command, JobInfo, JobProgress, JobState } from "../generated/api";

export type JobAction =
  | "pause"
  | "resume"
  | "resumeRecovered"
  | "cancel"
  | "showErrors"
  | "reopenConflict";

/** Controls valid for this job's current state. */
export function controlsFor(job: JobInfo): JobAction[] {
  return controlsForState(job.state, job.awaiting_resume);
}

export function controlsForState(state: JobState, awaitingResume = false): JobAction[] {
  switch (state) {
    case "Running":
      return ["pause", "cancel"];
    case "Paused":
      return ["resume", "cancel"];
    case "Queued":
      // Fresh waiters under the concurrency cap stay Queued without a Resume
      // control. Only journal recoveries (awaiting_resume) get ResumeRecovered.
      return awaitingResume ? ["resumeRecovered", "cancel"] : ["cancel"];
    case "AwaitingDecision":
      return ["reopenConflict", "cancel"];
    case "CompletedWithErrors":
      return ["showErrors"];
    default:
      return [];
  }
}

/** Wire command for a control, or null when the action is UI-only. */
export function commandForAction(jobId: number, action: JobAction): Command | null {
  switch (action) {
    case "pause":
      return { PauseJob: { job: jobId } };
    case "resume":
      return { ResumeJob: { job: jobId } };
    case "resumeRecovered":
      return { ResumeRecovered: { job: jobId } };
    case "cancel":
      return { CancelJob: { job: jobId } };
    case "showErrors":
    case "reopenConflict":
      return null;
  }
}

/** Destination summary from the bounded job payload (parked target when known). */
export function destinationSummary(job: JobInfo): string {
  return job.parked_on?.target ?? "—";
}

export function formatProgress(progress: JobProgress): string {
  return `${progress.items_done}/${progress.items_total} items`;
}
