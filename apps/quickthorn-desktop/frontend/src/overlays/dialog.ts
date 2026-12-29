/**
 * Shell overlay dismissal — always go through `HTMLDialogElement.close()`.
 *
 * Unmounting via `<Show>` alone skips the dialog's focus-restore path (D8 /
 * same pattern as `IntroOverlay`). Esc (native cancel→close), Cancel, and
 * successful confirm all call this; the dialog's `onClose` listener is what
 * notifies the parent to clear the open signal.
 */
export function closeShellDialog(dialog: HTMLDialogElement | undefined | null): void {
  dialog?.close();
}

/**
 * Give focus back to an open dialog that lost it.
 *
 * A button that disables itself while its action runs drops focus to the page
 * body, and the dialog's keys then go nowhere until the user clicks or presses
 * Tab (review 2026-11-19, FV1). Call this when the action settles. It does
 * nothing while focus is still inside the dialog, or while a dialog opened on
 * top of this one is showing.
 */
export function restoreDialogFocus(
  dialog: HTMLDialogElement | undefined | null,
  fallback: () => HTMLElement | undefined | null,
): boolean {
  if (dialog == null || !dialog.open) return false;
  const doc = dialog.ownerDocument;
  const active = doc.activeElement;
  // A disabled element may still be reported as active; it cannot take keys.
  const usable = active != null && active !== doc.body && dialog.contains(active)
    && !(active as HTMLButtonElement).disabled;
  if (usable) return false;
  const open = [...doc.querySelectorAll<HTMLDialogElement>("dialog[open]")];
  if (open[open.length - 1] !== dialog) return false;
  const target = fallback();
  if (target == null) return false;
  target.focus();
  return true;
}
