/**
 * Viewer shell helpers (first-class-file-preview).
 *
 * The window itself renders through the shared FilePreview surface
 * (`filePreview.ts` / `FilePreview.tsx`); what remains here is the single
 * dismiss path and the focus-restore target, plus the bounded window length
 * the viewer autorun still asserts with.
 */
import type { PaneSide } from "../generated/api";
import { focusInPaneTree } from "../panel/activePaneFocus";
import { focusCatalogue } from "../panel/catalogueKeys";
import { paneRowsTestId } from "../panel/paneTestIds";

/**
 * Page size for a bounded `Query::View` probe.
 *
 * Matches the CLI `query view` default (length 50) so desktop and headless
 * stay on the same memory discipline — never whole-file.
 */
export const VIEW_WINDOW_LEN = 50;

/** Shell `execute(id)` — used by the dismiss path (view.close). */
export type ViewerExecuteFn = (id: string) => Promise<unknown>;

/**
 * Single UI dismiss path (Esc / Close / re-F3): drop the core viewer session,
 * clear the shell open signal, return focus to the active pane rows.
 */
export async function dismissViewer(deps: {
  execute: ViewerExecuteFn;
  clearOpen: () => void;
  focusPane: () => void;
}): Promise<void> {
  try {
    await deps.execute("view.close");
  } catch {
    // UI is still dismissed; core may already have no session.
  }
  deps.clearOpen();
  deps.focusPane();
}

/**
 * Focus the active pane's row scroller (`tabIndex={0}`) after the viewer
 * dialog closes — same restore target History/other overlays rely on via
 * native `<dialog>` focus restore, made explicit so a missing scroller is
 * a quiet no-op rather than a lost caret.
 */
export function focusPaneRows(side: PaneSide, root: ParentNode = document): void {
  if (focusInPaneTree(root, side)) return;
  const el = root.querySelector<HTMLElement>(
    `[data-testid="${paneRowsTestId(side)}"]`,
  );
  // A pane showing Trash or the Network list has no file rows; focus that
  // route panel instead of leaving focus on the page body (review 2026-11-19, NW3).
  if (el != null) el.focus();
  else {
    const trash = root.querySelector<HTMLElement>(`[data-testid="pane-${side}-trash-panel"]`);
    if (trash != null) trash.focus();
    else focusCatalogue(side);
  }
}
