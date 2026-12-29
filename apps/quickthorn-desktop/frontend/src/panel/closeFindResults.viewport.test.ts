import { describe, expect, it } from "vitest";

import type { PaneChromeSnapshot, WindowResult } from "../generated/api";
import { decideCursorReveal } from "./cursorReveal";
import { scrollTopToRevealCursor, type Viewport } from "./window";

/**
 * workspace-find-redesign task 2.2 (reconciliation C5) — after
 * `find.close_results` the pane's scroll position is frontend state: core
 * restores the tab's own directory cursor, and FilePanel's reveal effect
 * (`decideCursorReveal` → `scrollTopToRevealCursor`) must bring that cursor
 * into view with the normal clamping against the DIRECTORY's row count — not
 * keep a scroll offset that only made sense over the (longer) hit list.
 *
 * Both halves are the production path FilePanel runs on every landed
 * chrome/window pair; nothing here is close-specific code.
 */

const TAB = 7;
const PATH = "/fixture";

const findChrome: PaneChromeSnapshot = {
  breadcrumbs: [],
  filter: null,
  find_results: { root: "/elsewhere", pattern: "*.log", total: 1_000 },
  listing_kind: "find_results",
  path: PATH,
  provider_kind: "Local",
  provider_label: "Local",
  sort_direction: "Asc",
  sort_key: "Name",
};

/** The tab's own directory chrome, as core answers it after the close. */
const directoryChrome: PaneChromeSnapshot = {
  ...findChrome,
  find_results: null,
  listing_kind: "directory",
};

const windowAt = (cursorIndex: number, total: number): WindowResult => ({
  complete: true,
  cursor_index: cursorIndex,
  enumeration_phase: "Complete",
  generation: 1,
  listing_error: null,
  rows: [],
  total,
});

describe("closing find results restores a clamped directory viewport", () => {
  it("reveals the restored directory cursor even at the same numeric index as the hit cursor", () => {
    const cursor = 3;
    const fed = decideCursorReveal(undefined, TAB, findChrome, windowAt(cursor, 1_000));
    // The same index, so only the listing identity change can trigger this.
    const closed = decideCursorReveal(fed.next, TAB, directoryChrome, windowAt(cursor, 10));

    expect(closed.revealCursorIndex).toBe(cursor);
    expect(closed.next?.listingKind).toBe("directory");
    expect(closed.next?.findPattern).toBeNull();
  });

  it("clamps a scroll offset left deep in the hit list to the directory's rows", () => {
    const rowHeightPx = 20;
    const directoryRows = 10;
    const fedScroll: Viewport = {
      heightPx: 5 * rowHeightPx,
      rowHeightPx,
      // Scrolled to hit 900 of 1 000 — far past the directory's end.
      scrollTopPx: 900 * rowHeightPx,
    };
    const restoredCursor = directoryRows - 1;

    const next = scrollTopToRevealCursor(restoredCursor, fedScroll, directoryRows);

    const maxScroll = Math.max(0, directoryRows * rowHeightPx - fedScroll.heightPx);
    expect(next).toBeLessThanOrEqual(maxScroll);
    expect(next).toBeGreaterThanOrEqual(0);
    const rowTop = restoredCursor * rowHeightPx;
    expect(rowTop).toBeGreaterThanOrEqual(next);
    expect(rowTop + rowHeightPx).toBeLessThanOrEqual(next + fedScroll.heightPx);
  });

  it("returns to the top when the restored cursor is the first directory row", () => {
    const rowHeightPx = 20;
    const fedScroll: Viewport = { heightPx: 100, rowHeightPx, scrollTopPx: 400 * rowHeightPx };

    expect(scrollTopToRevealCursor(0, fedScroll, 10)).toBe(0);
  });
});
