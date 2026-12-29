/**
 * Bridge calls for the locations-menu product-loop autorun
 * (`QUICKTHORN_UI_AUTORUN=locations-menu`) — phase-2b-ii-locations-menu: prove
 * that opening the locations overlay via `panel.drive_menu` and confirming
 * a location with `locations.open` actually changes the target pane path,
 * not merely that a dialog opened.
 *
 * Kept separate from `overlays-autorun.ts` / `theme-cycle-autorun.ts` /
 * `intro/autorun.ts`: each shares only the "ask whether this run was
 * requested, then report back" shape, not the scenario itself.
 */
import { invoke } from "@tauri-apps/api/core";

import { locationsAutorunSucceeded } from "./overlays/autorun-proof";

/** Is the shell asking the locations-menu scenario to drive itself and exit? */
export async function locationsMenuAutorunRequested(): Promise<boolean> {
  try {
    return await invoke<boolean>("locations_menu_autorun_requested");
  } catch {
    return false;
  }
}

/**
 * Tell the shell the pane paths observed before/after the locations pick,
 * plus the chosen root, so it can print the machine-readable token and exit.
 */
export async function reportLocationsMenuResult(
  beforePath: string,
  afterPath: string,
  chosenRoot: string,
): Promise<void> {
  const ok = locationsAutorunSucceeded(beforePath, afterPath, chosenRoot);
  await invoke("report_locations_menu_result", {
    ok,
    beforePath,
    afterPath,
    chosenRoot,
  }).catch((err: unknown) => {
    console.error("could not deliver the locations-menu autorun result", err);
  });
}
