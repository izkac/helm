/**
 * Keyboard focus inside the split Quick View (desktop-viewer spec: "Ctrl+Q
 * quick-view renders in the inactive pane").
 *
 * Focus is DOM focus only (ADR-0082): core never learns about it. The preview
 * body scrolls natively, so focus has to sit on the body itself, and that
 * element is replaced whenever another file or mode loads. This module keeps
 * the reader in the preview across those swaps. Content without a body (a
 * folder summary, a document card, "Loading…") is read on the pane root.
 */
import { isQuickViewPreviewFocusTarget, QUICK_VIEW_BODY } from "./quickview";

interface Reader {
  focus: () => void;
  keepFocus: () => boolean;
}

/** Only one Quick View is mounted at a time: it covers the inactive pane. */
let current: Reader | null = null;

/** Move the keyboard into the open preview. False when none is mounted. */
export function focusQuickViewReader(): boolean {
  current?.focus();
  return current != null;
}

/**
 * True when the preview is being read, after putting back focus that a
 * replaced body dropped. The shell asks before it sends lost focus to a list.
 */
export function quickViewReaderKeepsFocus(): boolean {
  return current?.keepFocus() ?? false;
}

export function createQuickViewReader(
  root: HTMLElement,
  onReadingChange: (reading: boolean) => void,
): { focus: () => void; dispose: () => void } {
  const doc = root.ownerDocument;
  let reading = false;
  let last: Element = root;

  const body = () =>
    [...root.querySelectorAll<HTMLElement>(QUICK_VIEW_BODY)].find((el) => el.closest("[hidden]") == null);
  const focus = () => (body() ?? root).focus({ preventScroll: true });

  function setReading(next: boolean) {
    if (next === reading) return;
    reading = next;
    onReadingChange(next);
  }

  // Only focus landing somewhere real ends reading. Focus that merely
  // vanished with its element is `keepFocus`'s job.
  function onFocusIn(event: FocusEvent) {
    setReading(isQuickViewPreviewFocusTarget(event.target));
    if (reading) last = event.target as Element;
  }

  function keepFocus(): boolean {
    if (!reading) return false;
    const replaced = !last.isConnected || last.closest("[hidden]") != null;
    const bodyArrived = doc.activeElement === root && body() != null;
    if (!replaced && !bodyArrived) return false;
    focus();
    return true;
  }

  const observer = new MutationObserver(() => void keepFocus());
  observer.observe(root, { childList: true, subtree: true, attributes: true, attributeFilter: ["hidden"] });
  doc.addEventListener("focusin", onFocusIn);
  const reader = { focus, keepFocus };
  current = reader;

  return {
    focus,
    dispose: () => {
      observer.disconnect();
      doc.removeEventListener("focusin", onFocusIn);
      if (current === reader) current = null;
    },
  };
}
