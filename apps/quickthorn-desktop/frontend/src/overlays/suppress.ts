/**
 * Chord isolation while any modal chrome owns focus.
 *
 * Same precedent as `shouldSuppressChordsForIntro` / the name-prompt early
 * return in `main.tsx`: feeding `ChordResolver` while a dialog is open mutates
 * its pending-chord state even when the outcome is discarded. Named and
 * unit-tested so a missing early return is visible without a DOM.
 */

export interface OverlayChordState {
  introOpen: boolean;
  namePromptOpen: boolean;
  paletteOpen: boolean;
  /** Read-only Keyboard Help dialog; its search field owns editable input. */
  helpOpen: boolean;
  hotlistOpen: boolean;
  favoritesQuickMenuOpen?: boolean;
  historyOpen: boolean;
  locationsOpen: boolean;
  /** Unified SFTP/SMB setup modal. */
  addNetworkLocationOpen?: boolean;
  /** The Config UI overlay (group 3) — a keystroke aimed at its section
   *  list or a placeholder section must never also drive the panes. */
  settingsOpen: boolean;
  /** The permanent-delete confirmation (group 7). The only overlay raised
   *  *by* a workspace chord, which makes the leak concrete: a second press
   *  of that chord would queue a second refusal behind the open prompt, and
   *  a cursor/selection chord would move what the confirmed delete then
   *  resolves to — see `keys/confirmDelete.ts`. */
  confirmDeleteOpen: boolean;
  /** F3 viewer modal (phase-7-iii). Workspace chords must not leak while
   *  it owns focus. Quick-view (Ctrl+Q) is a pane swap, not this flag. */
  viewerOpen: boolean;
  comparisonOpen?: boolean;
  /** Alt+F7 find panel (phase-7-iii). Workspace chords must not leak while
   *  the form/results own focus. */
  findOpen: boolean;
  /** Ctrl+M multi-rename dialog (phase-7-iii). Workspace chords must not
   *  leak while rule inputs / preview own focus. */
  multiRenameOpen: boolean;
  /** Connection manager overlay (phase-7-iii). Palette-opened; workspace
   *  chords must not leak while the form / list / TOFU prompt own focus. */
  connectionsOpen: boolean;
  /** Properties / Open With dialog (desktop-file-tools). Optional so callers
   *  written before it keep type-checking; absent reads as closed. */
  fileToolOpen?: boolean;
  /** File context menu. Its own key handler owns menu traversal; unhandled
   *  bound keys must not leak through to workspace commands. */
  contextMenuOpen: boolean;
  /** Toolbar Settings popover. Nonmodal, but Escape and chords must not
   *  also drive the panes while it holds keyboard focus. */
  settingsMenuOpen?: boolean;
  /** The Help → Keymap → Help handoff, between the two modals. Help has
   *  closed and Settings has not opened yet (or the reverse), so neither
   *  flag above is set — and for that one gap the workspace must still not
   *  see the keys the user is pressing at a dialog. */
  helpHandoffActive?: boolean;
  /** Transfer details dialog. Workspace chords must not leak while it owns focus. */
  transferDetailsOpen?: boolean;
  /** Hypothetical copy/move request owns the destination field and keys. */
  transferRequestOpen?: boolean;
  /** A copy/move conflict (or failure) question is on screen. It answers
   *  with its own letters; Tab, F8, Shift+Delete, F5/F6 and every other
   *  workspace chord must not act on the panes behind it (UX-05). */
  conflictOpen?: boolean;
}

/** True when workspace chords must not reach the resolver. */
export function shouldSuppressChords(state: OverlayChordState): boolean {
  return (
    state.introOpen ||
    state.namePromptOpen ||
    state.paletteOpen ||
    state.helpOpen ||
    state.hotlistOpen ||
    state.favoritesQuickMenuOpen === true ||
    state.historyOpen ||
    state.locationsOpen ||
    state.addNetworkLocationOpen === true ||
    state.settingsOpen ||
    state.confirmDeleteOpen ||
    state.viewerOpen ||
    state.comparisonOpen === true ||
    state.findOpen ||
    state.multiRenameOpen ||
    state.connectionsOpen ||
    state.fileToolOpen === true ||
    state.contextMenuOpen ||
    state.settingsMenuOpen === true ||
    state.helpHandoffActive === true ||
    state.transferDetailsOpen === true ||
    state.transferRequestOpen === true ||
    state.conflictOpen === true
  );
}
