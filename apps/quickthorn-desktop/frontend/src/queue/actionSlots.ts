/**
 * Fixed three-slot action layout for one job's row — OPERATIONS.md "Expanded
 * queue": "Keep action slots fixed: Details, then Pause/Resume/Review when
 * available, then Cancel. Leave an unused middle slot empty ... do not shift
 * Cancel left." ("Missing Pause does not move Cancel".)
 *
 * Slot 0 is always Details, for every job regardless of state — Details is
 * available immediately, not gated on controls. Slot 1 and slot 2 are read
 * from `controls.ts`'s `controlsForState`, the single already-tested source
 * of which actions a state allows; this module does not re-derive that gate,
 * only lays its result into fixed columns.
 *
 * `controls.ts` calls the "reopen the conflict dialog" action `reopenConflict`
 * (its wire-adjacent name — it addresses `Command`-less UI-only behavior via
 * `queue.reopenConflict`). The row surface calls the same action "Review"
 * (OPERATIONS.md's "Awaiting decision" row: "Review, Cancel"). This module is
 * the one place that maps between the two names: `reopenConflict` (controls.ts)
 * <-> `review` (this file's `ActionSlot["kind"]`).
 */
import type { JobInfo } from "../generated/api";
import { controlsForState, type JobAction } from "./controls";

export type ActionSlot =
  | { kind: "details" }
  | { kind: "empty" }
  | { kind: "pause"; jobId: number }
  | { kind: "resume"; jobId: number }
  | { kind: "resumeRecovered"; jobId: number }
  | { kind: "review"; jobId: number }
  | { kind: "cancel"; jobId: number };

/** `controls.ts` naming -> this module's row-facing slot kind (see doc comment). */
const MIDDLE_SLOT_ACTION_TO_KIND: Partial<Record<JobAction, ActionSlot["kind"]>> = {
  pause: "pause",
  resume: "resume",
  resumeRecovered: "resumeRecovered",
  reopenConflict: "review",
};

export function actionSlots(job: JobInfo): [ActionSlot, ActionSlot, ActionSlot] {
  const actions = controlsForState(job.state, job.awaiting_resume);

  const middleAction = actions.find((action) => action in MIDDLE_SLOT_ACTION_TO_KIND);
  const middle: ActionSlot = middleAction
    ? { kind: MIDDLE_SLOT_ACTION_TO_KIND[middleAction]!, jobId: job.id }
    : { kind: "empty" };

  const last: ActionSlot = actions.includes("cancel")
    ? { kind: "cancel", jobId: job.id }
    : { kind: "empty" };

  return [{ kind: "details" }, middle, last];
}
