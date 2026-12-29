import { createSignal } from "solid-js";

import type { AddressedOutcome } from "../coreCommandGateway";
import { CoreError } from "../coreError";
import type { WorkspaceSnapshot } from "../generated/api";

export interface FindResultsExitOptions {
  /** The tab the pane shows right now — captured at the click. */
  tab: () => number;
  /** Close that tab's results (`orchestrator.exitFindResults` → `closeFindResults`). */
  close: (tab: number) => Promise<AddressedOutcome>;
  /** Core accepted the close (published, or the pane moved on meanwhile). */
  closed?: (tab: number, outcome: AddressedOutcome) => void;
  /**
   * Core refused the close. Called once the control is enabled again (it is
   * disabled while busy, which can drop focus), so focus can go back to it.
   */
  refused?: (tab: number) => void;
}

export type FindResultsExitOutcome = AddressedOutcome | "busy" | "failed";

/**
 * Why a Close results did not happen, said so the user knows what is on
 * screen and what to do: a tab that closed first is gone (nothing else
 * changed); any other refusal left the results where they were.
 */
export function closeResultsMessage(error: unknown): string {
  if (error instanceof CoreError && error.api.kind === "UnknownTab") {
    return "Could not close find results: that tab was closed first. Nothing else changed.";
  }
  const reason = error instanceof Error ? error.message : String(error);
  return `Could not close find results: ${reason}. The results are still shown — use Close results to try again.`;
}

/**
 * The fed pane's Close results controller (workspace-find-redesign 4.4). One
 * per FilePanel: it captures the tab at the click, keeps at most one close in
 * flight (repeated clicks are "busy", never a second command), and turns a
 * refusal into a local error for the pane instead of a console line. The
 * error stays until the user dismisses it or closes again, because a
 * missing-tab refusal lands after the pane already shows another tab.
 */
export function createFindResultsExit(options: FindResultsExitOptions) {
  const [closing, setClosing] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  async function close(): Promise<FindResultsExitOutcome> {
    if (closing()) return "busy";
    const tab = options.tab();
    setClosing(true);
    setError(null);
    let refused = false;
    try {
      const outcome = await options.close(tab);
      options.closed?.(tab, outcome);
      return outcome;
    } catch (refusal) {
      setError(closeResultsMessage(refusal));
      refused = true;
      return "failed";
    } finally {
      setClosing(false);
      if (refused) options.refused?.(tab);
    }
  }

  return {
    close,
    closing,
    error,
    dismissError: () => setError(null),
  };
}

/**
 * Whether `tab` is the tab the active pane shows — the only close quick view
 * follows (it previews the active pane's cursor, which core moved back from
 * the hit to the folder entry).
 */
export function closedTabIsActive(workspace: WorkspaceSnapshot, tab: number): boolean {
  const pane = workspace.active_side === "left" ? workspace.left : workspace.right;
  return pane.active_tab === tab;
}
