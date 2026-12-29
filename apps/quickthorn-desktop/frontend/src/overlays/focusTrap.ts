/**
 * One focus model for the modal network steps (task 5.7).
 *
 * A native `<dialog>` opened with `showModal()` already blocks the page behind
 * it, and browsers wrap Tab inside it. The wraparound is not part of the
 * HTML dialog contract everywhere Quickthorn runs (and is absent in the headless DOM
 * the tests use), so the editor and the saved manager trap Tab explicitly
 * against the same `[tabindex]`/control list — the same shape
 * `MountChoiceOverlay` already uses.
 */

const FOCUSABLE =
  'button:not(:disabled), input:not(:disabled), select:not(:disabled), ' +
  'textarea:not(:disabled), a[href], [tabindex]:not([tabindex="-1"])';

/**
 * Keep Tab inside `root`. Returns true when the event was handled (and
 * default-prevented), false when the key was not Tab or the step has no
 * focusable target.
 */
export function trapTabFocus(
  root: HTMLElement | undefined,
  event: KeyboardEvent,
): boolean {
  if (event.key !== "Tab" || root == null) return false;
  const targets = Array.from(root.querySelectorAll<HTMLElement>(FOCUSABLE)).filter(
    (element) => element.getClientRects().length > 0,
  );
  if (targets.length === 0) return false;
  const first = targets[0]!;
  const last = targets[targets.length - 1]!;
  if (!event.shiftKey && document.activeElement === last) {
    event.preventDefault();
    first.focus();
    return true;
  }
  if (event.shiftKey && document.activeElement === first) {
    event.preventDefault();
    last.focus();
    return true;
  }
  return false;
}
