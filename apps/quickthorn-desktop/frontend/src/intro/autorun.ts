/**
 * Bridge calls for the intro's own non-interactive autorun
 * (`QUICKTHORN_UI_AUTORUN=intro`) — task 8.3's route for proving that a real
 * dismissal writes `first_run_seen` to disk, without `xdotool` to send a
 * synthetic key to the running window from outside.
 *
 * Kept separate from `acceptance.ts`: that module's `Report`/`Verdict`
 * shape is about frame timing and roundtrips (R2/R9), which the intro has
 * nothing to do with. The two share only the "ask the shell whether this
 * run was requested, then report back" shape.
 */
import { invoke } from "@tauri-apps/api/core";

/** Is the shell asking the intro to drive its own dismissal and exit? */
export async function introAutorunRequested(): Promise<boolean> {
  try {
    return await invoke<boolean>("intro_autorun_requested");
  } catch {
    return false;
  }
}

/**
 * Tell the shell what the autorun actually observed, so it can print the
 * machine-readable token and exit. `ok` means "a fresh `Query::Settings`
 * re-issued after dismissal shows `first_run_seen = true`" — not merely
 * that the dialog closed. Those are different claims: `.close()` always
 * flips the dialog's `open` state even when the `UpdateSettings` dispatch
 * it triggers failed (an unwritable settings path, a core refusal), so
 * dialog state alone was proven to make this token green on a write that
 * never happened. See `main.tsx`'s `runIntroAutorun` for the re-query.
 */
export async function reportIntroResult(ok: boolean): Promise<void> {
  await invoke("report_intro_result", { ok }).catch((err: unknown) => {
    console.error("could not deliver the intro autorun result", err);
  });
}
