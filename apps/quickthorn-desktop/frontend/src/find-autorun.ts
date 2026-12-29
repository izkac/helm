/**
 * Bridge calls for the find product-loop autorun
 * (`QUICKTHORN_UI_AUTORUN=find`) — phase-7-iii-deferred-chrome task 4.4: prove
 * that starting find via `find.start`, polling `Query::Find` to completion,
 * jumping a hit, and cancelling actually land in core — not merely that a
 * dialog opened.
 */
import { invoke } from "@tauri-apps/api/core";

import {
  findAutorunSucceeded,
  type FindAutorunObservation,
} from "./overlays/autorun-proof";

/** Seed directory basename under the workspace root (see acceptance.rs). */
export const FIND_AUTORUN_SEED_DIR = "quickthorn-find-autorun";

/** Name pattern the autorun submits — matches only the seeded target. */
export const FIND_AUTORUN_NAME_PATTERN = "quickthorn-find-autorun-hit.txt";

/** Basename of the seeded hit file (leaf the jump must land on). */
export const FIND_AUTORUN_TARGET_FILE = "quickthorn-find-autorun-hit.txt";

/** Is the shell asking the find scenario to drive itself and exit? */
export async function findAutorunRequested(): Promise<boolean> {
  try {
    return await invoke<boolean>("find_autorun_requested");
  } catch {
    return false;
  }
}

/**
 * Tell the shell what the find autorun observed — fresh Find hit count,
 * jumped path, cursor after jump, cancel cleared session — so it can print
 * the machine-readable token and exit.
 */
export async function reportFindResult(
  observed: FindAutorunObservation,
): Promise<void> {
  const ok = findAutorunSucceeded(observed);
  await invoke("report_find_result", {
    ok,
    hitCountAfterComplete: observed.hitCountAfterComplete,
    jumpedHitPath: observed.jumpedHitPath,
    cursorNameAfterJump: observed.cursorNameAfterJump,
    cancelledClearedSession: observed.cancelledClearedSession,
  }).catch((err: unknown) => {
    console.error("could not deliver the find autorun result", err);
  });
}
