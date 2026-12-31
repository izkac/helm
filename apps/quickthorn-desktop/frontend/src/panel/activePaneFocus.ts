/**
 * One active-pane focus invariant (UX-01, 2026-11-20 audit).
 *
 * Type-to-Jump and every plain pane key only work while DOM focus sits on the
 * active pane's list. Before this, each overlay restored focus on its own and
 * several paths forgot: startup, `Tab` (focus stayed on the old pane's
 * scroller), the Shift+F4 name prompt, History → Esc, Browse network. This
 * module is the one place that puts focus back:
 *
 * - whenever no overlay owns the keyboard and focus has fallen to the page
 *   body (startup, an overlay that closed without restoring, a focused
 *   element that was removed or a click on bare chrome), and
 * - when the active side changes while focus is still on the other pane's
 *   list (`Tab`, a pointer pane switch).
 *
 * Focus already on a real control (a toolbar button, the quick filter, an
 * inline rename, the quick-view preview) is never taken away.
 */
import { createEffect, onCleanup, onMount } from "solid-js";

import type { PaneSide } from "../generated/api";
import { paneTestId } from "./paneTestIds";

export interface ActivePaneFocusDeps {
  /** Core's active side, or null while the workspace is not readable. */
  activeSide: () => PaneSide | null;
  activeFolder: () => string | null;
  /** True while any modal chrome owns the keyboard (`shouldSuppressChords`). */
  overlayOwnsFocus: () => boolean;
  /** True while the split Quick View is being read; it restores its own focus. */
  readerKeepsFocus?: () => boolean;
  /** Native file prompts can restore their toolbar opener on close. */
  operationPromptOpen: () => boolean;
  /** Tracked so a pane re-render (route change) re-checks focus. */
  revision: () => unknown;
  /** Focus the side's list (`focusPaneRows`). */
  focusPane: (side: PaneSide) => void;
  doc?: Document;
}

const EDITABLE_OR_CONTROL = "input, textarea, select, button, a, [contenteditable]";

/** A pane in tree mode has no visible file scroller to restore. */
export function focusInPaneTree(root: ParentNode, side: PaneSide): boolean {
  const panel = root.querySelector(`[data-testid="${paneTestId(side)}"] .panel--folder-tree`);
  if (!panel) return false;
  const tree = panel.querySelector<HTMLElement>('.folder-tree--in-pane [role="tree"]');
  (tree?.querySelector<HTMLElement>('[aria-selected="true"]') ?? tree)?.focus({ preventScroll: true });
  return true;
}

/**
 * Whether focus must be moved to `side`'s list right now.
 *
 * `sideChanged` widens the rule from "focus is nowhere" to "focus is also
 * still on the other pane's list".
 */
export function activePaneNeedsFocus(
  doc: Document,
  side: PaneSide,
  sideChanged: boolean,
): boolean {
  const active = doc.activeElement;
  if (active == null || active === doc.body || active === doc.documentElement) return true;
  if (!sideChanged) return false;
  const other: PaneSide = side === "left" ? "right" : "left";
  return active.closest(`[data-testid="${paneTestId(other)}"]`) != null
    && (active.closest(".folder-tree--in-pane") != null || active.closest(EDITABLE_OR_CONTROL) == null);
}

/** Install the invariant in the calling Solid owner (the shell). */
export function createActivePaneFocus(deps: ActivePaneFocusDeps): void {
  const doc = deps.doc ?? document;
  let lastSide: PaneSide | null = null;
  let lastFolder: string | null = null;
  let promptWasOpen = false;
  let disposed = false;

  function check(sideChanged: boolean, folderChanged: boolean, promptClosed: boolean) {
    if (disposed || deps.overlayOwnsFocus() || deps.readerKeepsFocus?.()) return;
    const side = deps.activeSide();
    if (side == null) return;
    const navigationControl = doc.activeElement?.closest(
      `.toolbar__nav-button, [data-testid="${paneTestId(side)}"] .panel__breadcrumbs`,
    );
    if (promptClosed || (folderChanged && navigationControl) || activePaneNeedsFocus(doc, side, sideChanged)) deps.focusPane(side);
  }

  // Deferred: an overlay's own close handler (which may hand focus to its
  // opener) runs first, and the pane DOM for a new route is in place.
  function schedule(sideChanged: boolean, folderChanged = false, promptClosed = false) {
    queueMicrotask(() => check(sideChanged, folderChanged, promptClosed));
  }

  createEffect(() => {
    const side = deps.activeSide();
    const owned = deps.overlayOwnsFocus();
    const promptOpen = deps.operationPromptOpen();
    const promptClosed = promptWasOpen && !promptOpen;
    promptWasOpen = promptOpen;
    const folder = deps.activeFolder();
    deps.revision();
    const folderChanged = lastFolder != null && folder != null && lastFolder !== folder;
    lastFolder = folder;
    if (side == null || owned) return;
    const sideChanged = lastSide != null && lastSide !== side;
    lastSide = side;
    schedule(sideChanged, folderChanged, promptClosed);
  });

  onMount(() => {
    // Focus that leaves for nowhere (removed element, click on bare chrome).
    const onFocusOut = (event: FocusEvent) => {
      if (event.relatedTarget == null) schedule(false);
    };
    doc.addEventListener("focusout", onFocusOut);
    onCleanup(() => {
      disposed = true;
      doc.removeEventListener("focusout", onFocusOut);
    });
  });
}
