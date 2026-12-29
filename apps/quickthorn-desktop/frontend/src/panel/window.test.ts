import { describe, expect, it } from "vitest";

import {
  CURSOR_SCROLL_MARGIN_ROWS,
  needsPagePrefetch,
  needsRefetch,
  OVERSCAN_ROWS,
  firstScreenFor,
  pageWindowFor,
  pageRowCount,
  placeRows,
  scrollTopToRevealCursor,
  scrollTopWithinRows,
  visibleRowCount,
  windowFor,
} from "./window";

const ROW = 22;

function viewport(heightPx: number, scrollTopPx = 0) {
  return { heightPx, scrollTopPx, rowHeightPx: ROW };
}

describe("what crosses the IPC boundary", () => {
  /**
   * ADR-0002's whole point, as an executable assertion: a 100,000-entry
   * directory and a 10-entry one cost the frontend the same.
   *
   * This is the test the `file-panel` capability names, and it is the one
   * that would fail if someone "simplified" the panel by fetching the
   * directory once and virtualizing only the DOM — which looks identical on
   * screen and is exactly the regression worth catching.
   */
  it("requests the same number of rows regardless of directory size", () => {
    const view = viewport(800);
    const small = windowFor(view, 10);
    const huge = windowFor(view, 100_000);

    expect(small.len).toBe(huge.len);
    expect(huge.len).toBeLessThan(200);
  });

  /** …and it scales with the viewport, which is the only thing it may depend on. */
  it("requests more rows for a taller viewport and fewer for a shorter one", () => {
    const short = windowFor(viewport(400), 100_000).len;
    const tall = windowFor(viewport(1600), 100_000).len;
    expect(tall).toBeGreaterThan(short);
  });

  it("covers a viewport whose height is not a whole number of rows", () => {
    // 800 / 22 = 36.36 rows: 37 are partly visible, so 38 must be fetched to
    // fill both clipped edges.
    expect(visibleRowCount(viewport(800))).toBe(38);
  });

  /**
   * The page PgUp/PgDn move by is the count of FULLY visible rows — not
   * `visibleRowCount`, which deliberately overshoots to cover clipped edge
   * rows; paging by it would skip rows the user never saw.
   */
  it("pages by the fully visible row count, never less than one", () => {
    expect(pageRowCount(viewport(800))).toBe(36);
    expect(pageRowCount(viewport(ROW * 3))).toBe(3);
    expect(pageRowCount(viewport(ROW - 1))).toBe(1);
    expect(pageRowCount({ heightPx: 800, scrollTopPx: 0, rowHeightPx: 0 })).toBe(1);
  });

  it("keeps the offset within the listing", () => {
    const total = 1_000;
    const atTop = windowFor(viewport(800, 0), total);
    const firstScreen = firstScreenFor(viewport(800, 0), total);
    expect(firstScreen).toEqual({ offset: 0, len: visibleRowCount(viewport(800)) });
    expect(needsRefetch(viewport(800, 0), total, firstScreen), "the overscan still has to follow").toBe(true);
    expect(atTop.offset).toBe(0);

    // Scrolled far past the end: the offset stops where a full window still
    // fits, so the last screen is not served a short window.
    const atEnd = windowFor(viewport(800, 999_999), total);
    expect(atEnd.offset).toBe(total - atEnd.len);
    expect(atEnd.offset + atEnd.len).toBe(total);
  });

  it("asks for a window starting before the first visible row", () => {
    const view = viewport(800, 100 * ROW);
    const { offset } = windowFor(view, 100_000);
    expect(offset).toBe(100 - OVERSCAN_ROWS);
  });

  it("survives a degenerate viewport rather than dividing by zero", () => {
    const zero = windowFor({ heightPx: 0, scrollTopPx: 0, rowHeightPx: 0 }, 100);
    expect(zero.offset).toBe(0);
    expect(Number.isFinite(zero.len)).toBe(true);
  });
});

describe("re-fetching", () => {
  it("fetches when nothing is held", () => {
    expect(needsRefetch(viewport(800), 1_000, null)).toBe(true);
  });

  /**
   * The overscan has to actually save round trips, or it is pure cost. A
   * trackpad emits dozens of scroll events per second; querying on each would
   * put the R2 budget on the critical path of every frame.
   */
  it("does not fetch while scrolling inside the overscan", () => {
    const held = windowFor(viewport(800, 100 * ROW), 100_000);
    const nudged = viewport(800, 105 * ROW);
    expect(needsRefetch(nudged, 100_000, held)).toBe(false);
  });

  it("fetches once the viewport leaves the held window", () => {
    const held = windowFor(viewport(800, 100 * ROW), 100_000);
    const jumped = viewport(800, 900 * ROW);
    expect(needsRefetch(jumped, 100_000, held)).toBe(true);
  });

  it("fetches when the window grows", () => {
    const held = windowFor(viewport(400), 100_000);
    expect(needsRefetch(viewport(1600), 100_000, held)).toBe(true);
  });

  it("fetches when scrolling back above the held window", () => {
    const held = windowFor(viewport(800, 500 * ROW), 100_000);
    expect(needsRefetch(viewport(800, 0), 100_000, held)).toBe(true);
  });

  it("keeps page-ahead data bounded and biased toward travel", () => {
    const view = viewport(800, 500 * ROW);
    const down = pageWindowFor(view, 100_000, 1);
    const up = pageWindowFor(view, 100_000, -1);
    const firstVisible = 500;
    const visible = visibleRowCount(view);

    expect(down.len).toBeLessThanOrEqual(200);
    expect(up.len).toBeLessThanOrEqual(200);
    expect(down.offset + down.len - (firstVisible + visible)).toBeGreaterThan(
      firstVisible - down.offset,
    );
    expect(firstVisible - up.offset).toBeGreaterThan(
      up.offset + up.len - (firstVisible + visible),
    );

    const tallView = viewport(150 * ROW, 500 * ROW);
    const tall = pageWindowFor(tallView, 100_000, 1);
    expect(tall.len).toBe(200);
    expect(tall.offset).toBeLessThanOrEqual(500);
    expect(tall.offset + tall.len).toBeGreaterThanOrEqual(500 + visibleRowCount(tallView));
  });

  it("prefetches page travel before the mounted window can go blank", () => {
    const view = viewport(800, 500 * ROW);
    const down = pageWindowFor(view, 100_000, 1);
    const up = pageWindowFor(view, 100_000, -1);

    expect(needsPagePrefetch(view, 100_000, null, 1)).toBe(true);
    expect(needsPagePrefetch(view, 100_000, windowFor(view, 100_000), 1)).toBe(true);
    expect(needsPagePrefetch(view, 100_000, down, 1)).toBe(false);
    expect(needsPagePrefetch(view, 100_000, up, -1)).toBe(false);

    const twoPagesDown = viewport(800, (500 + 2 * pageRowCount(view)) * ROW);
    const twoPagesUp = viewport(800, (500 - 2 * pageRowCount(view)) * ROW);
    expect(needsPagePrefetch(twoPagesDown, 100_000, down, 1)).toBe(true);
    expect(needsPagePrefetch(twoPagesUp, 100_000, up, -1)).toBe(true);
  });
});

describe("the cursor comes from core", () => {
  const rows = ["a", "b", "c"];

  it("marks the row core names, in view coordinates", () => {
    const placed = placeRows(rows, 100, 101);
    expect(placed.map((p) => p.index)).toEqual([100, 101, 102]);
    expect(placed.filter((p) => p.isCursor).map((p) => p.row)).toEqual(["b"]);
  });

  /**
   * The discriminating case for "computes neither locally" (task 3.4).
   *
   * Same rows, different `cursor_index` — as happens when a sort reorders
   * the view and core recomputes where the cursor landed. A panel tracking
   * its own index would keep marking the old position and this would fail.
   */
  it("follows core when the cursor moves under identical rows", () => {
    const before = placeRows(rows, 0, 0);
    const after = placeRows(rows, 0, 2);
    expect(before.find((p) => p.isCursor)?.row).toBe("a");
    expect(after.find((p) => p.isCursor)?.row).toBe("c");
  });

  it("marks nothing when the cursor is outside the view", () => {
    // `cursor_index` is null when the cursor's entry is filtered out.
    expect(placeRows(rows, 0, null).some((p) => p.isCursor)).toBe(false);
    expect(placeRows(rows, 0, undefined).some((p) => p.isCursor)).toBe(false);
    // …or simply not in this window.
    expect(placeRows(rows, 0, 900).some((p) => p.isCursor)).toBe(false);
  });

  /** Index 0 must not be confused with "no cursor" — a classic falsy bug. */
  it("treats a cursor at index zero as a cursor", () => {
    expect(placeRows(rows, 0, 0).find((p) => p.isCursor)?.row).toBe("a");
  });
});

describe("scroll follows the cursor", () => {
  it("uses a one-row cursor margin", () => {
    expect(CURSOR_SCROLL_MARGIN_ROWS).toBe(1);
  });

  it("keeps the viewport fixed while the cursor stays inside the symmetric safe region", () => {
    const visibleRows = CURSOR_SCROLL_MARGIN_ROWS * 2 + 5;
    const firstVisible = 10;
    const view = viewport(visibleRows * ROW, firstVisible * ROW);
    const firstSafeCursor = firstVisible + CURSOR_SCROLL_MARGIN_ROWS;
    const lastSafeCursor = firstVisible + visibleRows - CURSOR_SCROLL_MARGIN_ROWS - 1;

    for (let cursorIndex = firstSafeCursor; cursorIndex <= lastSafeCursor; cursorIndex += 1) {
      expect(scrollTopToRevealCursor(cursorIndex, view, 1_000)).toBe(view.scrollTopPx);
    }
  });

  it("follows a one-row move past the bottom safe edge by one row", () => {
    const visibleRows = CURSOR_SCROLL_MARGIN_ROWS * 2 + 5;
    const firstVisible = 10;
    const view = viewport(visibleRows * ROW, firstVisible * ROW);
    const lastSafeCursor = firstVisible + visibleRows - CURSOR_SCROLL_MARGIN_ROWS - 1;
    const cursorIndex = lastSafeCursor + 1;

    const next = scrollTopToRevealCursor(cursorIndex, view, 1_000);
    const expected = (cursorIndex + 1 + CURSOR_SCROLL_MARGIN_ROWS) * ROW - view.heightPx;

    expect(next).toBe(expected);
    expect(next - view.scrollTopPx).toBe(ROW);
    expect(next + view.heightPx - (cursorIndex + 1) * ROW).toBe(
      CURSOR_SCROLL_MARGIN_ROWS * ROW,
    );
  });

  it("follows a one-row move past the top safe edge by one row", () => {
    const visibleRows = CURSOR_SCROLL_MARGIN_ROWS * 2 + 5;
    const firstVisible = 20;
    const view = viewport(visibleRows * ROW, firstVisible * ROW);
    const firstSafeCursor = firstVisible + CURSOR_SCROLL_MARGIN_ROWS;
    const cursorIndex = firstSafeCursor - 1;
    const next = scrollTopToRevealCursor(cursorIndex, view, 1_000);
    const expected = (cursorIndex - CURSOR_SCROLL_MARGIN_ROWS) * ROW;

    expect(next).toBe(expected);
    expect(view.scrollTopPx - next).toBe(ROW);
    expect(cursorIndex * ROW - next).toBe(CURSOR_SCROLL_MARGIN_ROWS * ROW);
  });

  it("does not move the viewport when movement reverses inside the safe region", () => {
    const visibleRows = CURSOR_SCROLL_MARGIN_ROWS * 2 + 5;
    const heightPx = visibleRows * ROW;
    const firstVisible = 20;
    const view = viewport(heightPx, firstVisible * ROW);
    const lastSafeCursor = firstVisible + visibleRows - CURSOR_SCROLL_MARGIN_ROWS - 1;
    const downCursor = lastSafeCursor + 1;
    const down = scrollTopToRevealCursor(downCursor, view, 1_000);
    const upCursor = downCursor - 1;
    const reversedUp = scrollTopToRevealCursor(upCursor, viewport(heightPx, down), 1_000);
    const reversedDown = scrollTopToRevealCursor(downCursor, viewport(heightPx, reversedUp), 1_000);

    expect(down - view.scrollTopPx).toBe(ROW);
    expect(reversedUp).toBe(down);
    expect(reversedDown).toBe(down);
  });

  it("uses the same minimum movement for a changed listing reveal", () => {
    const visibleRows = CURSOR_SCROLL_MARGIN_ROWS * 2 + 5;
    const firstVisible = 20;
    const view = viewport(visibleRows * ROW, firstVisible * ROW);
    const cursorIndex = firstVisible + visibleRows + 3;

    const next = scrollTopToRevealCursor(cursorIndex, view, 1_000);
    const expected = (cursorIndex + 1 + CURSOR_SCROLL_MARGIN_ROWS) * ROW - view.heightPx;

    expect(next).toBe(expected);
    expect(next + view.heightPx - (cursorIndex + 1) * ROW).toBe(
      CURSOR_SCROLL_MARGIN_ROWS * ROW,
    );
  });

  it("clamps the one-row margin at both listing bounds", () => {
    const visibleRows = CURSOR_SCROLL_MARGIN_ROWS * 2 + 5;
    const total = visibleRows * 3;
    const heightPx = visibleRows * ROW;
    const maxScroll = total * ROW - heightPx;
    const topCursor = 0;
    const bottomCursor = total - 1;

    const atTop = scrollTopToRevealCursor(topCursor, viewport(heightPx, 10 * ROW), total);
    const atBottom = scrollTopToRevealCursor(bottomCursor, viewport(heightPx), total);

    expect(atTop).toBe(0);
    expect(atBottom).toBe(maxScroll);
    expect(topCursor * ROW).toBeGreaterThanOrEqual(atTop);
    expect((bottomCursor + 1) * ROW).toBeLessThanOrEqual(atBottom + heightPx);
  });

  it("shrinks the top and bottom margins symmetrically in a short viewport", () => {
    const visibleRows = CURSOR_SCROLL_MARGIN_ROWS + 1;
    const effectiveMarginPx = (visibleRows * ROW - ROW) / 2;
    const downCursor = visibleRows - 1;
    const downView = viewport(visibleRows * ROW, 0);
    const upCursor = 10;
    const upView = viewport(visibleRows * ROW, 10 * ROW);

    const down = scrollTopToRevealCursor(downCursor, downView, 1_000);
    const up = scrollTopToRevealCursor(upCursor, upView, 1_000);

    expect(down).toBe((downCursor + 1) * ROW + effectiveMarginPx - downView.heightPx);
    expect(up).toBe(upCursor * ROW - effectiveMarginPx);
    expect(down + downView.heightPx - (downCursor + 1) * ROW).toBe(effectiveMarginPx);
    expect(upCursor * ROW - up).toBe(effectiveMarginPx);
  });
});

describe("keeping a glide on drawn rows", () => {
  const held = { offset: 100, len: 50 };

  it("passes a target the drawn rows already cover", () => {
    expect(scrollTopWithinRows(110 * ROW, viewport(10 * ROW), held, 50)).toBe(110 * ROW);
  });

  it("stops at the last drawn row instead of scrolling into blank space", () => {
    expect(scrollTopWithinRows(200 * ROW, viewport(10 * ROW), held, 50)).toBe(140 * ROW);
    expect(scrollTopWithinRows(20 * ROW, viewport(10 * ROW), held, 50)).toBe(100 * ROW);
  });

  it("measures by the rows that arrived, not the rows requested", () => {
    expect(scrollTopWithinRows(200 * ROW, viewport(10 * ROW), held, 30)).toBe(120 * ROW);
  });

  it("does not hold a glide when nothing is drawn yet", () => {
    expect(scrollTopWithinRows(500, viewport(10 * ROW), null, 0)).toBe(500);
    expect(scrollTopWithinRows(500, viewport(10 * ROW), held, 0)).toBe(500);
  });
});

describe("Thumbnails grid windows (review: whole-tile scroll geometry)", () => {
  const TILE = 160;
  // 4 tiles per row, 3 rows fully visible.
  const grid = (scrollTopPx = 0) => ({ heightPx: 3 * TILE, scrollTopPx, rowHeightPx: TILE, columns: 4 });

  it("counts entries for whole grid rows", () => {
    expect(visibleRowCount(grid())).toBe((3 + 1) * 4);
    expect(pageRowCount(grid())).toBe(3 * 4);
  });

  it("starts every window on the first tile of a grid row", () => {
    for (const scroll of [0, TILE * 5, TILE * 50 + 37, TILE * 200]) {
      const { offset } = windowFor(grid(scroll), 1001);
      expect(offset % 4).toBe(0);
      expect(pageWindowFor(grid(scroll), 1001, 1).offset % 4).toBe(0);
      expect(pageWindowFor(grid(scroll), 1001, -1).offset % 4).toBe(0);
    }
  });

  it("reaches the last, partly filled grid row (re-review finding 1)", () => {
    for (const total of [1000, 1001, 1003]) {
      const bottom = grid(Math.ceil(total / 4) * TILE - 3 * TILE);
      for (const window of [windowFor(bottom, total), pageWindowFor(bottom, total, 1), pageWindowFor(bottom, total, -1)]) {
        expect(window.offset % 4).toBe(0);
        expect(window.offset + window.len).toBeGreaterThanOrEqual(total);
      }
    }
  });

  it("maps the scroll position to grid rows, not entries", () => {
    // Scrolled to grid row 50 = entry 200: the window must cover it.
    const held = windowFor(grid(TILE * 50), 1000);
    expect(held.offset).toBeLessThanOrEqual(200);
    expect(held.offset + held.len).toBeGreaterThanOrEqual(200 + visibleRowCount(grid()));
    expect(needsRefetch(grid(TILE * 50), 1000, held)).toBe(false);
    expect(needsRefetch(grid(TILE * 150), 1000, held)).toBe(true);
  });

  it("reveals the cursor's grid row with tile-sized steps", () => {
    // Entry 41 sits on grid row 10.
    const top = scrollTopToRevealCursor(41, grid(0), 1000);
    expect(top).toBe((10 + 1 + CURSOR_SCROLL_MARGIN_ROWS) * TILE - 3 * TILE);
    // Clamped to the last grid row: 1000 entries = 250 rows.
    expect(scrollTopToRevealCursor(999, grid(0), 1000)).toBe(250 * TILE - 3 * TILE);
  });

  it("clamps glides to the rendered grid rows", () => {
    const held = { offset: 40, len: 80 };
    expect(scrollTopWithinRows(0, grid(), held, 80)).toBe(10 * TILE);
    expect(scrollTopWithinRows(1e9, grid(), held, 80)).toBe(30 * TILE - 3 * TILE);
  });
});
