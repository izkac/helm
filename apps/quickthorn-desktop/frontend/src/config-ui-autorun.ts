/**
 * Bridge calls for the Config UI product-loop autorun
 * (`QUICKTHORN_UI_AUTORUN=config-ui`) — phase-7-ii-config-ui task 8.1: prove that
 * opening the Config UI overlay from inside the window reaches the two
 * capabilities it exists to add, rather than merely rendering a dialog.
 *
 * Kept separate from `overlays-autorun.ts` / `locations-menu-autorun.ts` /
 * `theme-cycle-autorun.ts` / `intro/autorun.ts`: each shares only the "ask
 * whether this run was requested, then report back" shape, not the scenario
 * itself.
 */
import { invoke } from "@tauri-apps/api/core";

import { query } from "./api";
import { configUiAutorunSucceeded, type ConfigUiObservation } from "./overlays/autorun-proof";
import type { QueryResult } from "./generated/api";

/**
 * Chords the autorun offers `pickUnboundChord` as rebind targets.
 *
 * Candidates, not a choice: which one is used is decided against the keymap
 * the running shell actually composed, so a future default binding on any of
 * these makes the autorun move to the next rather than silently rebind over
 * something. All are legal in `quickthorn_core::keymap::chord`'s grammar
 * (`[Ctrl+][Alt+][Shift+]<key>`, `F1`–`F12`), and the run fails rather than
 * guesses if every one of them is taken.
 */
export const CONFIG_UI_CHORD_CANDIDATES: readonly string[] = [
  "Ctrl+Alt+F9",
  "Ctrl+Alt+F10",
  "Ctrl+Alt+F11",
  "Ctrl+Alt+F12",
  "Ctrl+Alt+Shift+F9",
];

/** Is the shell asking the Config UI scenario to drive itself and exit? */
export async function configUiAutorunRequested(): Promise<boolean> {
  try {
    return await invoke<boolean>("config_ui_autorun_requested");
  } catch {
    return false;
  }
}

/**
 * What command `chord` reaches in the keymap the running shell has composed,
 * or `null` when it reaches nothing (`Unbound`) or is only a prefix
 * (`Pending`).
 *
 * `Query::ResolveChord` directly, deliberately **not** `ChordResolver.feed`:
 * that is the keypress path and it *executes* whatever it resolves, which
 * would make this reading of the keymap a side effect on the workspace. It is
 * the same distinction `overlays/keymap.ts`'s header draws for chord capture,
 * for the same reason. This asks the identical question a keypress asks, and
 * stops before the answer is acted on.
 */
export async function resolvedCommandForChord(chord: string): Promise<string | null> {
  const result: QueryResult = await query({ ResolveChord: { sequence: [chord] } });
  if (!("ChordResolution" in result)) {
    throw new Error(`expected a ChordResolution result, got ${Object.keys(result)[0]}`);
  }
  const resolution = result.ChordResolution;
  if (resolution === "Pending" || resolution === "Unbound") {
    return null;
  }
  return resolution.Command.id;
}

/**
 * Tell the shell everything the Config UI autorun observed after driving the
 * overlay, so it can print the machine-readable token and exit.
 *
 * `ok` is decided here by `configUiAutorunSucceeded` (unit-tested in
 * `overlays/autorun-proof.test.ts` against each way a broken shell could
 * still look green); the Rust side prints the verdict plus every value a
 * human or a script needs to see why.
 */
export async function reportConfigUiResult(observed: ConfigUiObservation): Promise<void> {
  const ok = configUiAutorunSucceeded(observed);
  await invoke("report_config_ui_result", {
    ok,
    themeBefore: observed.themeBefore,
    themeAfter: observed.themeAfter,
    themeAttr: observed.themeAttr,
    chord: observed.chord,
    command: observed.command,
    resolvedTo: observed.resolvedTo,
  }).catch((err: unknown) => {
    console.error("could not deliver the config-ui autorun result", err);
  });
}
