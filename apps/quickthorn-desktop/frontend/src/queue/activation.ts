/**
 * Guards a row control's activation against the row having regrouped between
 * gesture start and gesture end — queue-ui spec, "Queue ordering and
 * interaction preserve operation identity": "a pointer gesture spanning a
 * moved row MUST NOT activate a different job."
 *
 * `capturedJobId` is the job id a pointer-down/key-down captured on the row's
 * control; `currentJobIdAtRow` is whatever job id actually occupies that row
 * at pointer-up/key-up (or `undefined` if the row emptied out — e.g. its job
 * completed and left Active). A command is produced only when the two still
 * agree; otherwise the gesture is silently dropped rather than retargeted.
 *
 * Reuses `commandForAction` (`controls.ts`) for the actual wire mapping —
 * this module only decides *whether* to call it.
 */
import type { Command } from "../generated/api";
import { commandForAction, type JobAction } from "./controls";

export function resolveActivation(
  capturedJobId: number,
  currentJobIdAtRow: number | undefined,
  action: JobAction,
): Command | null {
  if (currentJobIdAtRow === undefined || currentJobIdAtRow !== capturedJobId) {
    return null;
  }
  return commandForAction(capturedJobId, action);
}
