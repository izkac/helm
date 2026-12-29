/**
 * Bridge calls for the overlays product-loop autorun
 * (`QUICKTHORN_UI_AUTORUN=overlays`) — phase-2b-ii-overlays: prove that opening
 * the command palette via `palette.open` and confirming a pick with a
 * domain side effect (`hotlist.add`) actually grows `Query::Hotlist`, not
 * merely that a dialog opened.
 *
 * Kept separate from `acceptance.ts` / `theme-cycle-autorun.ts` /
 * `intro/autorun.ts`: each shares only the "ask whether this run was
 * requested, then report back" shape, not the scenario itself.
 */
import { invoke } from "@tauri-apps/api/core";

import { overlaysAutorunSucceeded } from "./overlays/autorun-proof";

/** Is the shell asking the overlays scenario to drive itself and exit? */
export async function overlaysAutorunRequested(): Promise<boolean> {
  try {
    return await invoke<boolean>("overlays_autorun_requested");
  } catch {
    return false;
  }
}

/**
 * Tell the shell the hotlist counts observed before/after the palette pick
 * of `hotlist.add`, so it can print the machine-readable token and exit.
 */
export async function reportOverlaysResult(
  beforeCount: number,
  afterCount: number,
): Promise<void> {
  const ok = overlaysAutorunSucceeded(beforeCount, afterCount);
  await invoke("report_overlays_result", {
    ok,
    beforeCount,
    afterCount,
  }).catch((err: unknown) => {
    console.error("could not deliver the overlays autorun result", err);
  });
}
