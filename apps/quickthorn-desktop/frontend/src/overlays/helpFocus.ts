import type { PaneSide } from "../generated/api";

export interface HelpFocusTarget {
  isConnected: boolean;
  focus: () => void;
}

/** One owner for Help's open signal and its paired focus capture/restore. */
export function createHelpOverlayLifecycle(deps: {
  getOpen: () => boolean;
  setOpen: (open: boolean) => void;
  capture: () => void;
  restore: () => void;
}) {
  return {
    open() {
      if (!deps.getOpen()) deps.capture();
      deps.setOpen(true);
    },
    /**
     * Reopen on the Keymap return path. The origin captured when Help first
     * opened is still the one Done must hand the workspace back to — a
     * second capture here would record the Settings dialog that is closing.
     */
    reopen() {
      deps.setOpen(true);
    },
    close() {
      deps.setOpen(false);
      deps.restore();
    },
    /** Hand over to Settings/Keymap: the origin is kept for the return. */
    closeForHandoff() {
      deps.setOpen(false);
    },
  };
}

/**
 * Keep whatever owned the keyboard when Help opened.
 *
 * Two origins matter and they are not the same control. Help opened with F1
 * from a pane must return to *that* pane's file list, even if the active
 * side changed meanwhile. Help opened from the toolbar Settings menu must
 * return to the Settings trigger — the menu row that launched it is already
 * unmounted, so restoring "the control that was focused" only works because
 * the menu restores the trigger before routing. Anything else that has since
 * left the document falls through to the captured pane, then to the existing
 * active-pane helper.
 */
export function createHelpFocusRestorer(deps: {
  findPaneRows: (side: PaneSide) => HelpFocusTarget | null;
  activeControl?: () => HelpFocusTarget | null;
  fallback: (side: PaneSide) => void;
}) {
  let control: HelpFocusTarget | null = null;
  let paneRows: HelpFocusTarget | null = null;

  return {
    capture(side: PaneSide) {
      paneRows = deps.findPaneRows(side);
      const focused = deps.activeControl?.() ?? null;
      control = focused === paneRows ? null : focused;
    },
    restore(activeSide: PaneSide) {
      const capturedControl = control;
      const capturedRows = paneRows;
      control = null;
      paneRows = null;
      if (capturedControl?.isConnected) capturedControl.focus();
      else if (capturedRows?.isConnected) capturedRows.focus();
      else deps.fallback(activeSide);
    },
  };
}
