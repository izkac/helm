/**
 * Resize is its own reason to move the listing (`pane-mouse-actions`).
 *
 * A current row the user could see before a resize stays visible after it,
 * moved by the same minimum-movement safe-region policy as every cursor reveal.
 * A cursor the user scrolled away from by hand stays offscreen: nothing here
 * reveals a row that was not on screen, so wheel positions are the user's.
 *
 * Pure apart from the host it is given: the panel supplies the live scroller
 * geometry and the frame scheduler, so the whole policy runs under vitest's
 * `node` environment.
 */
import { pageRowCount, scrollTopToRevealCursor, visualRowCount, visualRowOf, type Viewport } from "./window";

/** What the correction reads from and writes to one pane's row scroller. */
export interface ViewportResizeHost {
  /** The scroller's live geometry. */
  measure: () => Viewport;
  /** The cursor row as displayed right now, or nothing. */
  cursorIndex: () => number | null | undefined;
  total: () => number;
  setScrollTop: (px: number) => void;
  /** Ask the pane's single-flight window fetch to cover the new viewport. */
  refreshWindow: () => void;
  requestFrame: (run: () => void) => number;
  cancelFrame: (handle: number) => void;
}

export interface ViewportResizeCorrection {
  /** A size notification arrived; the correction runs once on the next frame. */
  observe(): void;
  /** The page size PgUp/PgDn move by, measured from the viewport as it is now. */
  pageRows(): number;
  dispose(): void;
}

export function createViewportResizeCorrection(host: ViewportResizeHost): ViewportResizeCorrection {
  // The height the last handled frame saw. A resize does not move scrollTop on
  // its own (except the browser's clamp), so this height plus the current
  // scrollTop is the viewport the user was looking at before the resize.
  let recordedHeightPx: number | null = null;
  let frame: number | null = null;
  let disposed = false;

  const correct = () => {
    frame = null;
    const viewport = host.measure();
    const previousHeightPx = recordedHeightPx;
    recordedHeightPx = viewport.heightPx;
    // The first notification only records; a width-only change moves nothing.
    if (previousHeightPx == null || previousHeightPx === viewport.heightPx) return;
    const next = scrollTopAfterResize(previousHeightPx, viewport, host.cursorIndex(), host.total());
    if (next !== viewport.scrollTopPx) host.setScrollTop(next);
    host.refreshWindow();
  };

  return {
    observe() {
      if (disposed || frame != null) return;
      frame = host.requestFrame(correct);
    },
    pageRows: () => pageRowCount(host.measure()),
    dispose() {
      disposed = true;
      if (frame != null) host.cancelFrame(frame);
      frame = null;
    },
  };
}

/**
 * The scroll offset after a height change from `previousHeightPx` to
 * `viewport.heightPx`.
 *
 * The cursor row is corrected only when some of it was on screen before and it
 * is not fully on screen now. Anything else keeps the user's position, clamped
 * to the listing.
 */
function scrollTopAfterResize(
  previousHeightPx: number,
  viewport: Viewport,
  cursorIndex: number | null | undefined,
  total: number,
): number {
  if (viewport.rowHeightPx <= 0) return viewport.scrollTopPx;
  const maxScroll = Math.max(0, visualRowCount(total, viewport) * viewport.rowHeightPx - viewport.heightPx);
  const clamped = Math.min(viewport.scrollTopPx, maxScroll);
  if (cursorIndex == null || cursorIndex < 0 || cursorIndex >= total) return clamped;

  const rowTop = visualRowOf(cursorIndex, viewport) * viewport.rowHeightPx;
  const rowBottom = rowTop + viewport.rowHeightPx;
  const wasVisible = rowBottom > viewport.scrollTopPx && rowTop < viewport.scrollTopPx + previousHeightPx;
  const stillVisible = rowTop >= clamped && rowBottom <= clamped + viewport.heightPx;
  if (!wasVisible || stillVisible) return clamped;
  return scrollTopToRevealCursor(cursorIndex, { ...viewport, scrollTopPx: clamped }, total);
}
