/**
 * Bridge calls for the theme-cycle live-update autorun
 * (`QUICKTHORN_UI_AUTORUN=theme-cycle`) — F23 / route 2 (Part B): proving that
 * `execute("ui.theme_cycle")`, the real command-dispatch path a keybinding
 * would reach, changes the stored theme and the document with no restart.
 * `ui.theme_cycle` ships with no default binding (task 4.1, deliberate), so
 * nothing in the shipped desktop can drive it interactively — this autorun
 * calls the same `execute` function directly instead of fabricating one.
 *
 * Kept separate from `acceptance.ts` and `intro/autorun.ts` for the same
 * reason those two are separate from each other: each shares only the "ask
 * the shell whether this run was requested, then report back" shape, not
 * the scenario itself.
 */
import { invoke } from "@tauri-apps/api/core";

import { themeCycleAutorunSucceeded, type ThemeObservation } from "./theme";

/** Is the shell asking the theme-cycle scenario to drive itself and exit? */
export async function themeCycleAutorunRequested(): Promise<boolean> {
  try {
    return await invoke<boolean>("theme_cycle_autorun_requested");
  } catch {
    return false;
  }
}

/**
 * Tell the shell the stored theme and `data-theme` immediately before and after
 * driving `execute("ui.theme_cycle")`, and print the verdict
 * (`themeCycleAutorunSucceeded` in `theme.ts`) as a machine-readable token.
 */
export async function reportThemeCycleResult(
  before: ThemeObservation,
  after: ThemeObservation,
  expected: string,
): Promise<void> {
  const ok = themeCycleAutorunSucceeded(before, after, expected);
  const describe = (seen: ThemeObservation) => `${seen.stored}/${seen.attr ?? "none"}`;
  await invoke("report_theme_cycle_result", { ok, before: describe(before), after: describe(after) }).catch((err: unknown) => {
    console.error("could not deliver the theme-cycle autorun result", err);
  });
}
