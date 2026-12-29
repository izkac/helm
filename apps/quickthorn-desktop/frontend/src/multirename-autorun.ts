/**
 * Bridge calls for the multi-rename product-loop autorun
 * (`QUICKTHORN_UI_AUTORUN=multi-rename`) — phase-7-iii-deferred-chrome task 5.4:
 * preview → apply → job settle → verify renames via fresh listing → undo →
 * verify restore — not merely that the dialog opened.
 */
import { invoke } from "@tauri-apps/api/core";

import {
  multiRenameAutorunSucceeded,
  type MultiRenameAutorunObservation,
} from "./overlays/autorun-proof";

/** Basename A under the workspace root (search/replace participant). */
export const MULTI_RENAME_AUTORUN_FILE_A = "quickthorn-multirename-a.txt";

/** Basename B — discriminating peer; must rename to a different destination. */
export const MULTI_RENAME_AUTORUN_FILE_B = "quickthorn-multirename-b.txt";

/** Search substring shared by both seed files. */
export const MULTI_RENAME_AUTORUN_SEARCH = ".txt";

/** Replacement that turns A/B into the renamed pair below. */
export const MULTI_RENAME_AUTORUN_REPLACE = ".renamed";

/** Expected basename after apply for file A (computed from search/replace). */
export const MULTI_RENAME_AUTORUN_RENAMED_A = "quickthorn-multirename-a.renamed";

/** Expected basename after apply for file B. */
export const MULTI_RENAME_AUTORUN_RENAMED_B = "quickthorn-multirename-b.renamed";

/** Is the shell asking the multi-rename scenario to drive itself and exit? */
export async function multiRenameAutorunRequested(): Promise<boolean> {
  try {
    return await invoke<boolean>("multi_rename_autorun_requested");
  } catch {
    return false;
  }
}

/**
 * Tell the shell what the multi-rename autorun observed — names after apply
 * and after undo from fresh listing queries — so it can print the
 * machine-readable token and exit.
 */
export async function reportMultiRenameResult(
  observed: MultiRenameAutorunObservation,
): Promise<void> {
  const ok = multiRenameAutorunSucceeded(observed);
  await invoke("report_multi_rename_result", {
    ok,
    namesAfterApply: observed.namesAfterApply,
    namesAfterUndo: observed.namesAfterUndo,
    applyJobCompleted: observed.applyJobCompleted,
    globalUndoOwnedApply: observed.globalUndoOwnedApply,
    undoJobCompleted: observed.undoJobCompleted,
    globalUndoSpent: observed.globalUndoSpent,
  }).catch((err: unknown) => {
    console.error("could not deliver the multi-rename autorun result", err);
  });
}
