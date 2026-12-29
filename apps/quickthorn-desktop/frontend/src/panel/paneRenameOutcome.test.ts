import { describe, expect, it } from "vitest";

import type { RenameTarget } from "./inlineRename";
import {
  applyPaneRenameKey,
  attachPaneRenameJob,
  beginPaneRename,
  paneRenameEditorFor,
  setPaneRenameText,
  settlePaneRename,
  settlePaneRenameJob,
  settlePaneRenameSubmission,
  type PaneRenameDraft,
  type PaneRenameJobReport,
  type PaneRenameJobState,
} from "./paneRenameDraft";

function target(overrides: Partial<RenameTarget> = {}): RenameTarget {
  return {
    index: 1,
    generation: 70,
    source_id: 3,
    pane: "left",
    tab: 5,
    name: "draft.txt",
    is_dir: false,
    ...overrides,
  };
}

const enter = { key: "Enter", ctrl: false, shift: false, meta: false, isComposing: false };
const escape = { key: "Escape", ctrl: false, shift: false, meta: false, isComposing: false };

function submitted(name = "final.txt"): PaneRenameDraft {
  const opened = beginPaneRename(null, target());
  if (opened.draft === null || opened.decision !== null) throw new Error("fixture");
  const outcome = applyPaneRenameKey(setPaneRenameText(opened.draft, name), enter);
  if (outcome.command?.kind !== "submit") throw new Error("fixture must submit");
  return attachPaneRenameJob(outcome.draft, 41);
}

/**
 * The queue's answer for one settled job, as the shell reads it: the state
 * plus the two honest counters `quickthorn-api::JobInfo` carries beside it. A state
 * name alone cannot say whether a `CompletedWithErrors` job renamed anything,
 * which is exactly the bug review round 1 found.
 */
function job(
  state: PaneRenameJobState,
  overrides: { failure_count?: number; skipped?: number } = {},
): PaneRenameJobReport {
  return { state, failure_count: 0, skipped: 0, ...overrides };
}

describe("duplicate pending submission", () => {
  it("refuses a second Enter while the first job is in flight", () => {
    const first = submitted();
    const repeat = applyPaneRenameKey(first, enter);

    expect(repeat.draft).toEqual(first);
    expect(repeat.command).toBeNull();
    // No editor input either: the draft is back in `live` only once core or
    // the queue has answered.
    expect(paneRenameEditorFor(first)).toBeNull();
  });

  it("refuses Escape while the job is in flight, so a cancel cannot race it", () => {
    const first = submitted();
    const cancelled = applyPaneRenameKey(first, escape);

    expect(cancelled.command).toBeNull();
    expect(cancelled.draft.state).toBe("submitting");
  });
});

describe("preflight refusal", () => {
  it("keeps the entered text and the target, and shows an inline error", () => {
    const refused = settlePaneRename(submitted("bad/name"), { kind: "InvalidPath" });

    expect(refused.state).toBe("live");
    expect(refused.text).toBe("bad/name");
    expect(refused.target).toEqual(target());
    expect(refused.error).toMatch(/name/i);
    // The editor comes back with the text still in it.
    expect(paneRenameEditorFor(refused)?.text).toBe("bad/name");
    expect(paneRenameEditorFor(refused)?.error).toBe(refused.error);
  });

  it("leaves a refused draft submittable again, with the refusal cleared on edit", () => {
    const refused = settlePaneRename(submitted("bad/name"), { kind: "InvalidPath" });
    const resubmitted = applyPaneRenameKey(refused, enter);

    expect(resubmitted.command).toEqual({ kind: "submit", name: "bad/name" });
  });
});

describe("job outcomes", () => {
  it("clears the draft on a clean success and names the destination", () => {
    const settled = settlePaneRenameJob(submitted("final.txt"), job("Completed"));

    expect(settled.draft?.state).toBe("cancelled");
    // The name the job renamed to is what the shell follows afterwards; it is
    // the one the submission carried, not a re-read of the row.
    expect(settled.draft?.submittedText).toBe("final.txt");
    expect(paneRenameEditorFor(settled.draft)).toBeNull();
  });

  it.each(["Failed", "Cancelled"] as const)("recovers the draft on a %s job", (state) => {
    const settled = settlePaneRenameJob(submitted("final.txt"), job(state));

    expect(settled.draft?.state).toBe("live");
    expect(settled.draft?.text).toBe("final.txt");
    expect(settled.draft?.target).toEqual(target());
    // The message says the text is kept, so the user can retry or discard.
    expect(settled.error).toMatch(/kept|retry|cancel/i);
  });

  /**
   * Review round 1, finding 3. `quickthorn-ops` settles a job as
   * `CompletedWithErrors` whenever anything failed or was skipped, so for a
   * single-target rename it means the file was NOT renamed — reporting that as
   * success and clearing the draft told the user a failed rename worked.
   */
  it("recovers the draft when the job completed with a failure", () => {
    const settled = settlePaneRenameJob(
      submitted("final.txt"),
      job("CompletedWithErrors", { failure_count: 1 }),
    );

    expect(settled.draft?.state).toBe("live");
    expect(settled.draft?.text).toBe("final.txt");
    expect(settled.draft?.target).toEqual(target());
    expect(settled.error).toMatch(/kept|retry|cancel/i);
  });

  /**
   * A skip is not a success either: for one target "skipped" means the
   * requested rename did not happen. `JobInfo::is_clean_outcome` counts only
   * failures, and the queue's own copy distinguishes the two facts, so the
   * shell asks both.
   */
  it("recovers the draft when the job completed having skipped its only target", () => {
    const settled = settlePaneRenameJob(submitted("final.txt"), job("CompletedWithErrors", { skipped: 1 }));

    expect(settled.draft?.state).toBe("live");
    expect(settled.draft?.text).toBe("final.txt");
    expect(settled.error).toMatch(/kept|retry|cancel/i);
  });

  it("keeps the draft attached while the job is parked on a conflict", () => {
    const parked = settlePaneRenameJob(submitted("final.txt"), job("AwaitingDecision"));

    expect(parked.draft?.state).toBe("submitting");
    expect(parked.parked).toBe(true);
    expect(parked.message).toMatch(/conflict|decision|resolve/i);
    // No second conflict surface: the existing queue card owns resolution, so
    // this only reports that one is waiting.
    expect(parked.draft?.target).toEqual(target());
  });

  it.each(["Queued", "Running", "Paused"] as const)("leaves the draft in flight while %s", (state) => {
    const inFlight = settlePaneRenameJob(submitted(), job(state));

    expect(inFlight.draft?.state).toBe("submitting");
    expect(inFlight.parked).toBe(false);
  });

  it("reports success without the queue claiming it before a real outcome", () => {
    // Submitting alone is never success: only a terminal clean state clears.
    const inFlight = submitted();
    expect(inFlight.state).toBe("submitting");
    expect(inFlight.submittedText).toBe("final.txt");
    expect(paneRenameEditorFor(inFlight)).toBeNull();
  });
});

/**
 * Fix 1 of native verification: `file.rename` used to answer `Ok` with no job
 * id, and the shell attached "no job" as if it were a job — leaving the draft
 * in `submitting` forever, invisible, while `beginPaneRename` refused every
 * later rename in the session with `resolve-existing`.
 *
 * The pair below is the shell-level transition: what core answered, then
 * whether the session's *next* rename can still open.
 */
describe("what core answered for the submission", () => {
  it("follows a named job while it is still in flight", () => {
    const attached = settlePaneRenameSubmission(submitted("final.txt"), 41);

    expect(attached.state).toBe("submitting");
    expect(attached.job).toBe(41);
    expect(attached.submittedText).toBe("final.txt");
  });

  it("clears the draft when core queued nothing, so the next rename opens", () => {
    // The unchanged-name answer: core names no job because there is no job.
    const settled = settlePaneRenameSubmission(submitted("final.txt"), null);
    expect(settled.state).toBe("cancelled");

    const second = beginPaneRename(settled, target({ index: 0, name: "other.txt" }));
    expect(second.decision).toBeNull();
    expect(second.draft?.target.name).toBe("other.txt");
    expect(second.draft?.state).toBe("live");
  });

  it("proves the guard fires: a submission left without a job blocks the next open", () => {
    // The defect, reproduced through the transition the shell used to take:
    // `attachPaneRenameJob(draft, null)` keeps a draft that no surface shows.
    const stranded = attachPaneRenameJob(submitted("final.txt"), null);
    expect(stranded.state).toBe("submitting");
    expect(stranded.job).toBeNull();
    expect(paneRenameEditorFor(stranded)).toBeNull();

    const refused = beginPaneRename(stranded, target({ index: 0, name: "other.txt" }));
    expect(refused.decision).toBe("resolve-existing");
    expect(refused.draft?.text).toBe("final.txt");
  });
});

/**
 * Review round 1, finding 6. A retry after a terminal failure must be followed
 * through the NEW job, never through the previous one's id: the completion
 * effect reads `queue.job(draft.job)`, so a stale id left behind by a recovery
 * would re-settle the fresh attempt from the old terminal job and the new job
 * would never be followed at all.
 */
describe("a retry after a terminal failure", () => {
  it.each(["Failed", "Cancelled"] as const)(
    "clears the previous job's id when the draft returns to the editor after %s",
    (state) => {
      const settled = settlePaneRenameJob(submitted("final.txt"), job(state));
      expect(settled.draft?.state).toBe("live");
      expect(settled.draft?.job).toBeNull();
    },
  );

  it("follows the second submission's own job instead of the first one's", () => {
    const recovered = settlePaneRenameJob(submitted("final.txt"), job("Failed"));
    const retry = applyPaneRenameKey(recovered.draft!, enter);
    expect(retry.command).toEqual({ kind: "submit", name: "final.txt" });
    // The new submission carries no job id yet, so the completion effect has
    // nothing stale to settle it with.
    expect(retry.draft.job).toBeNull();
    // The first attempt's terminal id is gone with the recovery, so the old
    // job cannot settle anything even if the effect observed it.
    expect(recovered.draft?.job).toBeNull();

    // The new attempt is followed through the NEW id, and only that one.
    const followed = settlePaneRenameSubmission(retry.draft, 77);
    expect(followed.state).toBe("submitting");
    expect(followed.job).toBe(77);
    expect(settlePaneRenameJob(followed, job("Completed")).draft?.state).toBe("cancelled");
  });
});
