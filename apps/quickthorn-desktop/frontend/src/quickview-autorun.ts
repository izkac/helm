/**
 * Bridge calls for the quick-view product-loop autorun
 * (`QUICKTHORN_UI_AUTORUN=quick-view`) — phase-7-iii-deferred-chrome task 3.3: prove
 * that enabling via `view.quick_toggle`, syncing after a cursor move through
 * `Query::QuickView`, and disabling actually land in core — not merely that
 * the inactive pane swapped locally.
 *
 * Kept separate from `viewer-autorun.ts`: each shares only the "ask whether
 * this run was requested, then report back" shape, not the scenario itself.
 */
import { invoke } from "@tauri-apps/api/core";

import {
  quickViewAutorunSucceeded,
  type QuickViewAutorunObservation,
} from "./overlays/autorun-proof";

/** Basename A the shell seeds for enable (see acceptance.rs). */
export const QUICKVIEW_AUTORUN_FILE_A = "quickthorn-quickview-autorun-a.txt";

/** Basename B the shell seeds for the cursor-move sync assert. */
export const QUICKVIEW_AUTORUN_FILE_B = "quickthorn-quickview-autorun-b.txt";

/** Is the shell asking the quick-view scenario to drive itself and exit? */
export async function quickViewAutorunRequested(): Promise<boolean> {
  try {
    return await invoke<boolean>("quick_view_autorun_requested");
  } catch {
    return false;
  }
}

/**
 * Tell the shell what the quick-view autorun observed — fresh QuickView
 * paths after enable and cursor move, and whether toggle-off yielded
 * `QuickViewDisabled` — so it can print the machine-readable token and exit.
 *
 * `ok` is decided here by `quickViewAutorunSucceeded` (unit-tested in
 * `overlays/autorun-proof.test.ts`); the Rust side prints the verdict plus
 * every value a human or script needs to see why.
 */
export async function reportQuickViewResult(
  observed: QuickViewAutorunObservation,
): Promise<void> {
  const ok = quickViewAutorunSucceeded(observed);
  await invoke("report_quick_view_result", {
    ok,
    pathAfterEnable: observed.pathAfterEnable,
    pathAfterCursorMove: observed.pathAfterCursorMove,
    disabledAfterToggleOff: observed.disabledAfterToggleOff,
  }).catch((err: unknown) => {
    console.error("could not deliver the quick-view autorun result", err);
  });
}
