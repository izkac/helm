import { describe, expect, it } from "vitest";

import { createViewportResizeCorrection } from "./viewportResize";
import {
  MAX_PAGE_WINDOW_ROWS,
  OVERSCAN_ROWS,
  pageWindowFor,
  scrollTopToRevealCursor,
  windowFor,
  type Viewport,
} from "./window";

/**
 * Tasks 2.2/2.3 (`pane-mouse-actions`): a resize keeps a previously visible
 * current row visible with minimum movement, leaves a cursor the user scrolled
 * away from where it is, and page capacity follows the new viewport while
 * listing requests stay bounded.
 */

// Fixture geometry: the row scroller is the window minus the pane chrome around it.
const ROW = 27;
const PANE_CHROME_PX = 173;
const scrollerFor = (windowHeightPx: number) => windowHeightPx - PANE_CHROME_PX;
const AT_1280_800 = scrollerFor(800);
const AT_1024_640 = scrollerFor(640);
const LARGE = 20_000;
const ITEM_10_000 = 10_000 - 1;

interface PaneFixture {
  total: number;
  cursor: number | null;
  heightPx: number;
  scrollTopPx: number;
}

function pane(initial: PaneFixture) {
  const state = { ...initial };
  const frames = new Map<number, () => void>();
  let nextHandle = 1;
  const scrolls: number[] = [];
  let windowRefreshes = 0;
  const viewport = (): Viewport => ({ heightPx: state.heightPx, scrollTopPx: state.scrollTopPx, rowHeightPx: ROW });
  const correction = createViewportResizeCorrection({
    measure: viewport,
    cursorIndex: () => state.cursor,
    total: () => state.total,
    setScrollTop: (px) => {
      scrolls.push(px);
      state.scrollTopPx = px;
    },
    refreshWindow: () => {
      windowRefreshes += 1;
    },
    requestFrame: (run) => {
      const handle = nextHandle++;
      frames.set(handle, run);
      return handle;
    },
    cancelFrame: (handle) => {
      frames.delete(handle);
    },
  });
  const flush = () => {
    const pending = [...frames.values()];
    frames.clear();
    pending.forEach((run) => run());
  };
  /** What the browser does by itself: a new height, and scrollTop clamped to the new maximum. */
  const resize = (heightPx: number) => {
    state.heightPx = heightPx;
    state.scrollTopPx = Math.min(state.scrollTopPx, Math.max(0, state.total * ROW - heightPx));
    correction.observe();
  };
  // The observer's first notification only records the starting size.
  correction.observe();
  flush();
  return {
    state,
    correction,
    flush,
    resize,
    viewport,
    scrolls,
    pendingFrames: () => frames.size,
    windowRefreshes: () => windowRefreshes,
  };
}

function fullyVisible(index: number, view: { heightPx: number; scrollTopPx: number }): boolean {
  return index * ROW >= view.scrollTopPx && (index + 1) * ROW <= view.scrollTopPx + view.heightPx;
}

/** Where keyboard navigation from the top leaves the viewport for `cursor`. */
function keyboardPlaced(cursor: number, total: number, heightPx: number): PaneFixture {
  return {
    total,
    cursor,
    heightPx,
    scrollTopPx: scrollTopToRevealCursor(cursor, { heightPx, scrollTopPx: 0, rowHeightPx: ROW }, total),
  };
}

describe("resizing keeps a previously visible current row", () => {
  it("keeps item 10,000 visible when 1280×800 shrinks to 1024×640, and pages by the new capacity", () => {
    const p = pane(keyboardPlaced(ITEM_10_000, LARGE, AT_1280_800));
    const before = p.state.scrollTopPx;
    expect(fullyVisible(ITEM_10_000, p.state)).toBe(true);
    // Left alone, this shrink hides the row: the fixture exercises the correction.
    expect(fullyVisible(ITEM_10_000, { heightPx: AT_1024_640, scrollTopPx: before })).toBe(false);
    const oldPage = Math.floor(AT_1280_800 / ROW);
    const newPage = Math.floor(AT_1024_640 / ROW);
    expect(newPage).not.toBe(oldPage);
    expect(p.correction.pageRows()).toBe(oldPage);

    p.resize(AT_1024_640);
    // A page command that arrives before the coalesced frame already uses the new viewport.
    expect(p.correction.pageRows()).toBe(newPage);
    p.flush();

    expect(fullyVisible(ITEM_10_000, p.state)).toBe(true);
    expect(p.state.scrollTopPx).toBe(
      scrollTopToRevealCursor(ITEM_10_000, { heightPx: AT_1024_640, scrollTopPx: before, rowHeightPx: ROW }, LARGE),
    );
    // Minimum movement, not a re-centre: never more than the height that was lost.
    expect(p.state.scrollTopPx - before).toBeGreaterThan(0);
    expect(p.state.scrollTopPx - before).toBeLessThanOrEqual(AT_1280_800 - AT_1024_640);
    expect(p.correction.pageRows()).toBe(newPage);
    expect(p.windowRefreshes()).toBe(1);
  });

  it("keeps the listing's last row visible when a shrink would cut it off", () => {
    const total = 500;
    const last = total - 1;
    const p = pane(keyboardPlaced(last, total, AT_1280_800));
    const before = p.state.scrollTopPx;
    expect(fullyVisible(last, p.state)).toBe(true);
    expect(fullyVisible(last, { heightPx: AT_1024_640, scrollTopPx: before })).toBe(false);

    p.resize(AT_1024_640);
    p.flush();

    expect(fullyVisible(last, p.state)).toBe(true);
    expect(p.state.scrollTopPx).toBe(total * ROW - AT_1024_640);
  });

  it("does not move a current row the resize leaves visible", () => {
    const cursor = 40;
    // The cursor sits one row below the top edge, inside the safe region.
    const p = pane({ total: LARGE, cursor, heightPx: AT_1280_800, scrollTopPx: (cursor - 1) * ROW });
    p.resize(AT_1024_640);
    p.flush();
    p.resize(AT_1280_800);
    p.flush();
    expect(p.scrolls).toEqual([]);
    expect(p.state.scrollTopPx).toBe((cursor - 1) * ROW);
    expect(p.windowRefreshes()).toBe(2);
  });
});

describe("a cursor scrolled away by hand stays where the user left it", () => {
  it("does not snap a shrinking pane back to an offscreen cursor", () => {
    const manualTop = 5_000 * ROW;
    const offscreen = pane({ total: LARGE, cursor: 10, heightPx: AT_1280_800, scrollTopPx: manualTop });
    expect(fullyVisible(10, offscreen.state)).toBe(false);
    // Control: the same shrink at the same position over a visible cursor does correct.
    const bottomRow = Math.floor((manualTop + AT_1280_800) / ROW) - 1;
    const visible = pane({ total: LARGE, cursor: bottomRow, heightPx: AT_1280_800, scrollTopPx: manualTop });
    expect(fullyVisible(bottomRow, visible.state)).toBe(true);

    for (const p of [offscreen, visible]) {
      p.resize(AT_1024_640);
      p.flush();
    }

    expect(visible.scrolls).toHaveLength(1);
    expect(fullyVisible(bottomRow, visible.state)).toBe(true);
    expect(offscreen.scrolls).toEqual([]);
    expect(offscreen.state.scrollTopPx).toBe(manualTop);
    // Its window still follows the new capacity.
    expect(offscreen.windowRefreshes()).toBe(1);
  });

  it("only clamps a manual position at the listing's end when the pane grows", () => {
    const total = 500;
    const p = pane({ total, cursor: 3, heightPx: AT_1024_640, scrollTopPx: total * ROW - AT_1024_640 });
    p.resize(AT_1280_800);
    p.flush();
    expect(p.scrolls).toEqual([]);
    expect(p.state.scrollTopPx).toBe(total * ROW - AT_1280_800);
    expect(fullyVisible(3, p.state)).toBe(false);
  });
});

describe("resize notifications are coalesced and requests stay bounded", () => {
  it("runs one correction and one window request per frame, from the latest size", () => {
    const p = pane(keyboardPlaced(ITEM_10_000, LARGE, AT_1280_800));
    const before = p.state.scrollTopPx;
    for (const heightPx of [AT_1280_800 - ROW, AT_1280_800 - 3 * ROW, AT_1024_640]) p.resize(heightPx);
    expect(p.pendingFrames()).toBe(1);

    p.flush();
    expect(p.windowRefreshes()).toBe(1);
    expect(p.scrolls).toEqual([
      scrollTopToRevealCursor(ITEM_10_000, { heightPx: AT_1024_640, scrollTopPx: before, rowHeightPx: ROW }, LARGE),
    ]);

    // A width-only change leaves the vertical capacity alone: nothing to do.
    p.correction.observe();
    p.flush();
    expect(p.windowRefreshes()).toBe(1);
    expect(p.scrolls).toHaveLength(1);
  });

  it("stops observing after dispose", () => {
    const p = pane(keyboardPlaced(ITEM_10_000, LARGE, AT_1280_800));
    p.resize(AT_1024_640);
    p.correction.dispose();
    expect(p.pendingFrames()).toBe(0);
    p.resize(AT_1024_640 - ROW);
    p.flush();
    expect(p.scrolls).toEqual([]);
    expect(p.windowRefreshes()).toBe(0);
  });

  it.each([
    ["empty", 0, null],
    ["small", 3, 1],
    ["large", LARGE, ITEM_10_000],
  ] as const)("keeps page moves and listing requests valid in a %s directory", (_name, total, cursor) => {
    const start = cursor == null
      ? { total, cursor, heightPx: AT_1280_800, scrollTopPx: 0 }
      : keyboardPlaced(cursor, total, AT_1280_800);
    const p = pane(start);
    // Shrink, collapse below one row, then grow back.
    for (const heightPx of [AT_1024_640, ROW / 2, AT_1280_800]) {
      p.resize(heightPx);
      p.flush();
      const view = p.viewport();

      expect(p.correction.pageRows()).toBe(Math.max(1, Math.floor(heightPx / ROW)));
      expect(view.scrollTopPx).toBeGreaterThanOrEqual(0);
      expect(view.scrollTopPx).toBeLessThanOrEqual(Math.max(0, total * ROW - heightPx));
      if (cursor != null && heightPx >= ROW) expect(fullyVisible(cursor, view)).toBe(true);

      const ordinary = windowFor(view, total);
      expect(ordinary.len).toBe(windowFor(view, 1_000_000).len);
      expect(ordinary.len).toBeLessThanOrEqual(Math.ceil(heightPx / ROW) + 1 + 2 * OVERSCAN_ROWS);
      for (const direction of [1, -1] as const) {
        const paged = pageWindowFor(view, total, direction);
        expect(paged.len).toBeLessThanOrEqual(MAX_PAGE_WINDOW_ROWS);
        expect(paged.offset).toBeGreaterThanOrEqual(0);
        expect(paged.offset).toBeLessThanOrEqual(Math.max(0, total - paged.len));
      }
    }
  });
});
