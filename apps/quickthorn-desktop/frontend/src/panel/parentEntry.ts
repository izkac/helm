import type { Row, WindowResult } from "../generated/api";

/**
 * The pinned parent entry (`pane-parent-entry`).
 *
 * Core emits it as view index 0 of a directory that `nav.parent` can leave,
 * marks it with `Row.is_parent`, and reports `WindowResult.has_parent_entry`.
 * `total` counts content entries only, so the view a virtualizer sizes for is
 * one row longer than the item count the footer shows. Every index the pane
 * sends back (cursor, activation, ranges) is a view index; core converts.
 */
type WindowShape = Pick<WindowResult, "total" | "has_parent_entry" | "sections">;

/** True for the parent entry. The flag is the identity; the name is presentation. */
export function isParentRow(row: Pick<Row, "is_parent">): boolean {
  return row.is_parent === true;
}

/** Rows in the active view: content plus the parent entry when there is one. */
export function viewLength(window: WindowShape | null | undefined, bootstrap: number): number {
  if (window == null) return bootstrap;
  return window.total + (window.has_parent_entry === true ? 1 : 0);
}

/** Content entries only — the footer's item count, comparable to what the provider listed. */
export function contentTotal(window: WindowShape | null | undefined, bootstrap: number): number {
  // Folding changes how many entries can be navigated, not the item count.
  return window?.sections?.groups.reduce((sum, group) => sum + group.count, 0) ?? window?.total ?? bootstrap;
}

/**
 * The parent entry's Ext, Size and Modified cells: empty, as the reference
 * draws them, so it never reads like a folder whose size was not computed
 * (that one shows `—`).
 */
export function parentEntryCells(_row: Row): { extension: string; size: string; modified: string } {
  return { extension: "", size: "", modified: "" };
}
