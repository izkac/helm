import { describe, expect, it } from "vitest";

import { commandForAction } from "./controls";
import { resolveActivation } from "./activation";

/**
 * Group 1 red test for workspace-operations-redesign task 1.2, regression 4
 * ("Regrouping cannot retarget a command") — see
 * `openspec/changes/workspace-operations-redesign/specs/queue-ui/spec.md`,
 * "Queue ordering and interaction preserve operation identity", scenario
 * "Completing a neighbor cannot retarget cancellation".
 *
 * `activation.ts` does not exist yet; group 4 (task 4.3) makes this pass. Do
 * not add production code here.
 *
 * `resolveActivation` models a pointer/keyboard gesture: the job id captured
 * when the gesture starts (pointer-down / key-down on a row's control) versus
 * the job id actually occupying that row when the gesture ends (pointer-up /
 * key-up). A command is produced only when the two still agree.
 */

const JOB_A_ID = 101;
const JOB_D_ID = 404;

describe("resolveActivation — regrouping cannot retarget a command", () => {
  it("produces no command when the row holds a different job at gesture end", () => {
    // Gesture begins on job A's Cancel row.
    const capturedJobId = JOB_A_ID;
    // Before pointer-up, the list regroups and a different job (D) now
    // occupies that row.
    const currentJobIdAtRow = JOB_D_ID;

    const result = resolveActivation(capturedJobId, currentJobIdAtRow, "cancel");

    expect(result).toBeNull();
  });

  it("still produces the command for A when the captured id still matches at gesture end", () => {
    const capturedJobId = JOB_A_ID;
    const currentJobIdAtRow = JOB_A_ID;

    const result = resolveActivation(capturedJobId, currentJobIdAtRow, "cancel");

    expect(result).toEqual(commandForAction(JOB_A_ID, "cancel"));
    expect(result).toEqual({ CancelJob: { job: JOB_A_ID } });
  });

  it("also guards a pause activation, not only cancel", () => {
    const capturedJobId = JOB_A_ID;

    expect(resolveActivation(capturedJobId, JOB_D_ID, "pause")).toBeNull();
    expect(resolveActivation(capturedJobId, JOB_A_ID, "pause")).toEqual(
      commandForAction(JOB_A_ID, "pause"),
    );
  });

  it("produces no command when the row has emptied out (no job at all)", () => {
    const capturedJobId = JOB_A_ID;
    const currentJobIdAtRow = undefined;

    expect(resolveActivation(capturedJobId, currentJobIdAtRow, "cancel")).toBeNull();
  });
});
