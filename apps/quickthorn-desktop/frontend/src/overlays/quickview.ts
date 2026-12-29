/**
 * Quick-view shell helpers (first-class-file-preview).
 *
 * The preview itself renders through the shared FilePreview surface
 * (`filePreview.ts` / `FilePreview.tsx`), and enablement is CORE workspace
 * state read from the snapshot — what remains here is the pane-side
 * arithmetic the shell mounts by, plus the bounded window length the
 * quick-view autorun still asserts with.
 */
import type { PaneSide } from "../generated/api";
import { isMaximizeShortcut } from "./viewerChrome";

/**
 * Page size for a bounded `Query::QuickView` probe.
 *
 * Matches the CLI `query quick-view` window length (50) so desktop and
 * headless stay on the same memory discipline.
 */
export const QUICKVIEW_WINDOW_LEN = 50;

/** Opposite pane — quick-view renders here while enabled. */
export function inactiveSide(active: PaneSide): PaneSide {
  return active === "left" ? "right" : "left";
}

/** True when this pane should show `<QuickView>` instead of the listing. */
export function paneShowsQuickView(
  enabled: boolean,
  paneSide: PaneSide,
  activeSide: PaneSide,
): boolean {
  return enabled && paneSide === inactiveSide(activeSide);
}

/** Editable-target chords owned by the mounted Quick View search input. */
export function isQuickViewEditableShortcut(
  event: {
    key: string;
    ctrlKey?: boolean;
    shiftKey?: boolean;
    altKey?: boolean;
    metaKey?: boolean;
    target?: unknown;
  },
): boolean {
  if (
    !event.ctrlKey ||
    event.shiftKey ||
    event.altKey ||
    event.metaKey
  ) {
    return false;
  }
  const key = event.key.toLowerCase();
  if (key !== "f" && key !== "g") return false;
  const target = event.target as { getAttribute?: (name: string) => string | null } | null;
  return target?.getAttribute?.("data-testid") === "quick-view-search-input";
}

/**
 * True when `target` sits inside the quick-view preview scroller — the
 * narrow, testable predicate `routeKeyDown` uses to decide whether a
 * keydown belongs to the focused preview (TC-style click-to-focus:
 * quick-view-focus-and-rich-preview). Keyed off the scroller's
 * `data-testid`, same precedent as {@link isQuickViewEditableShortcut}'s
 * search-input check above, rather than a live DOM query — a plain object
 * exposing `closest()` is enough to exercise this without a DOM.
 */
export function isQuickViewPreviewFocusTarget(target: unknown): boolean {
  if (typeof target !== "object" || target === null) return false;
  const element = target as { closest?: (selector: string) => unknown };
  if (typeof element.closest !== "function") return false;
  return element.closest('[data-testid="quick-view-scroller"]') !== null;
}

/** Enter reports the location of Enter itself, so use the shell's physical Alt tracking. */
export function isQuickViewPaneExpandShortcut(event: KeyboardEvent, rightAltDown: boolean): boolean {
  return isMaximizeShortcut(event) && !event.shiftKey && !event.repeat &&
    !rightAltDown && !event.getModifierState?.("AltGraph");
}

export function isQuickViewSizeShortcut(event: {
  key: string; ctrlKey?: boolean; shiftKey?: boolean; altKey?: boolean; metaKey?: boolean;
}): boolean {
  return !!event.ctrlKey && !!event.shiftKey && !event.altKey && !event.metaKey &&
    event.key.toLowerCase() === "q";
}

/** Ctrl+G is quick-view-local; search chords must still resolve through core. */
export function routeQuickViewLocalShortcut(
  event: {
    key: string;
    ctrlKey?: boolean;
    shiftKey?: boolean;
    altKey?: boolean;
    metaKey?: boolean;
    preventDefault: () => void;
  },
  openGoto: () => void,
  toggleSize?: () => void,
): boolean {
  if (toggleSize && isQuickViewSizeShortcut(event)) {
    event.preventDefault();
    toggleSize();
    return true;
  }
  if (
    event.ctrlKey &&
    !event.shiftKey &&
    !event.altKey &&
    !event.metaKey &&
    event.key.toLowerCase() === "g"
  ) {
    event.preventDefault();
    openGoto();
    return true;
  }
  return false;
}
