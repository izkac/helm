/**
 * Pure model for who the activity strip's inline controls address
 * (workspace-shell-redesign, queue-ui spec: "Reference activity strip
 * preserves truthful job controls").
 *
 * With exactly one active job, the strip may show state-valid controls
 * addressed to that job's opaque id. With zero or two-or-more active jobs,
 * the strip must not guess a target: it shows idle or aggregate progress and
 * sends the user to the job panel for per-job control. There is no
 * "kind" that carries a control without a job id attached, by construction.
 *
 * "Active" is `isActiveJob` from `aggregate.ts` — the same predicate the
 * progress aggregate uses, so the strip can never claim a single target while
 * the bar is summing a different set. Which controls are valid is
 * `controlsFor` from `controls.ts` (recovered `Queued` jobs get
 * `resumeRecovered`, never `resume`); this module does not re-derive either.
 */
import type { JobInfo } from "../generated/api";
import { isActiveJob } from "./aggregate";
import { controlsFor, type JobAction } from "./controls";

export type ActivityStripTarget =
  | { kind: "idle" }
  | { kind: "single"; jobId: number; controls: readonly JobAction[] }
  | { kind: "aggregate"; activeCount: number };

/** The jobs the strip speaks for — terminal jobs are not among them. */
export function activeJobs(jobs: readonly JobInfo[]): JobInfo[] {
  return jobs.filter((job) => isActiveJob(job.state));
}

export function activityStripTarget(jobs: readonly JobInfo[]): ActivityStripTarget {
  const active = activeJobs(jobs);
  if (active.length === 0) {
    // Idle, including after a job has failed.
    //
    // This briefly surfaced terminal `CompletedWithErrors` / `Failed` jobs here,
    // to answer the group-02 review's point that queue-ui asks for errors to
    // "remain visible and actionable" and the strip only reached them via the
    // job panel. It was withdrawn by the final review, which found the cure
    // worse than the complaint:
    //
    //   - `controlsForState("Failed")` is `[]` (`controls.ts`), so a hard
    //     failure drew a banner with nothing to click;
    //   - `quickthorn-ops`' `jobs()` never prunes terminal records, so ONE failure
    //     pinned the strip out of its idle state for the rest of the session,
    //     breaking queue-ui's own "Idle state retains global access" scenario;
    //   - the `Failed` arm was added after the last acceptance run and so was
    //     never exercised on the real product.
    //
    // Errors stay visible and actionable in the job panel, which is where they
    // have working controls. Surfacing them here needs an acknowledgement or
    // dismissal path first — registered as a deferral, not left as an intent.
    return { kind: "idle" };
  }
  // The one active job, which is not necessarily `jobs[0]`: the opaque id
  // travels with the controls so a Pause can never land on another job.
  const [job] = active;
  if (active.length === 1 && job) {
    return { kind: "single", jobId: job.id, controls: controlsFor(job) };
  }
  return { kind: "aggregate", activeCount: active.length };
}
