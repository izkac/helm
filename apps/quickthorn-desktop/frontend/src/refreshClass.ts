/**
 * Commands that only move the cursor or change selection marks — the listing
 * path, tab set, and totals are unchanged, so a full Workspace reload (and the
 * panel remount flicker that follows) is wasted work. The active tab's window
 * is re-queried instead.
 */
export function isCursorOrSelectionOnly(commandId: string): boolean {
  return commandId.startsWith("cursor.") || commandId.startsWith("select.");
}

/**
 * `view.sort` re-orders the active tab's rows. A folder re-sort arrives as a
 * listing event, but a fed Find-results pane's does not (UX-10), so the shell
 * re-queries the active window itself.
 */
export function reordersActiveWindow(commandId: string): boolean {
  return commandId === "view.sort";
}

/**
 * The identity a pane's chrome (header, sort indicator) is re-read on. A fed
 * pane's own sort is not in the workspace snapshot (that carries the folder's
 * sort underneath), so its identity also follows the tab's revision.
 */
export function paneChromeIdentity(
  tab: { path: string; listing_kind?: string | null; sort_key?: string | null; sort_direction?: string | null },
  revision: number,
): string {
  const fed = tab.listing_kind === "find_results" ? `\u0000${revision}` : "";
  return `${tab.path}\u0000${tab.listing_kind ?? ""}\u0000${tab.sort_key}\u0000${tab.sort_direction}${fed}`;
}
