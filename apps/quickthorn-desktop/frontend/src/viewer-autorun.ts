/**
 * Bridge calls for the viewer product-loop autorun
 * (`QUICKTHORN_UI_AUTORUN=viewer`) — phase-7-iii-deferred-chrome task 2.4: prove
 * that opening the viewer via `view.open`, reading windows through
 * `Query::View`, switching mode, scrolling a large fixture, and closing
 * actually land in core — not merely that a dialog opened.
 *
 * Kept separate from `overlays-autorun.ts` / `config-ui-autorun.ts`: each
 * shares only the "ask whether this run was requested, then report back"
 * shape, not the scenario itself.
 */
import { invoke } from "@tauri-apps/api/core";

import {
  viewerAutorunSucceeded,
  type ViewerAutorunObservation,
} from "./overlays/autorun-proof";

/** Basename the shell seeds for the large scroll fixture (see acceptance.rs). */
export const VIEWER_AUTORUN_LARGE_FILE = "quickthorn-viewer-autorun-large.txt";

/** Is the shell asking the viewer scenario to drive itself and exit? */
export async function viewerAutorunRequested(): Promise<boolean> {
  try {
    return await invoke<boolean>("viewer_autorun_requested");
  } catch {
    return false;
  }
}

/**
 * Tell the shell what the viewer autorun observed — fresh View payloads,
 * mode switch, close clearing the session, and scroll frame samples — so it
 * can print the machine-readable token and exit.
 *
 * `ok` is decided here by `viewerAutorunSucceeded` (unit-tested in
 * `overlays/autorun-proof.test.ts`); the Rust side prints the verdict plus
 * every value a human or script needs to see why.
 */
export async function reportViewerResult(
  observed: ViewerAutorunObservation,
  frameMs: number[],
): Promise<void> {
  const ok = viewerAutorunSucceeded(observed);
  await invoke("report_viewer_result", {
    ok,
    openedPayloadKind: observed.openedPayloadKind,
    modeAfterSwitch: observed.modeAfterSwitch,
    closedClearedSession: observed.closedClearedSession,
    scrollFrameCount: observed.scrollFrameCount,
    scrollPages: observed.scrollPages,
    frameMs,
  }).catch((err: unknown) => {
    console.error("could not deliver the viewer autorun result", err);
  });
}
