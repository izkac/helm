/**
 * Addressing a rendered window by the absolute listing index a draft captured.
 *
 * Native verification of `pane-inline-rename` found that the inline editor
 * never opened on the fixture's ~210-character filename (it opened on a
 * ~100-character one) and that Resume left the banner up without restoring the
 * editor. Measured in the running app: the pane rendered a 103-row window whose
 * first row carried `aria-posinset="203"` (offset 202), the long name sat at
 * absolute index 304 — and the shell and the panel both read that index
 * straight out of the window slice (`rows.at(304)`, length 103). The lookup
 * found nothing, so the chord and the context menu were silent no-ops; in the
 * Resume case the same arithmetic read a *different* file that happened to sit
 * at window-relative position 2.
 *
 * The fixture below is that window: a listing long enough that the scrolled
 * window starts well past index 0, with the captured index computed from the
 * listing rather than typed in.
 */
import { describe, expect, it } from "vitest";

import {
  addressListingRow,
  rowAtListingIndex,
  windowFor,
  type Viewport,
} from "./window";

const ROW_HEIGHT = 27;
/** 300 scroll rows plus a handful of fixture names, as the native spec builds. */
const LISTING = Array.from({ length: 305 }, (_, index) => `row-${String(index).padStart(3, "0")}`);

function viewport(scrollTopPx: number): Viewport {
  return { heightPx: 570, scrollTopPx, rowHeightPx: ROW_HEIGHT };
}

/** The window the pane holds after the user scrolls to the very bottom. */
function bottomWindow() {
  const request = windowFor(viewport(LISTING.length * ROW_HEIGHT), LISTING.length);
  return { request, rows: LISTING.slice(request.offset, request.offset + request.len) };
}

describe("rowAtListingIndex", () => {
  it("reads a scrolled window by the absolute index the draft captured", () => {
    const { request, rows } = bottomWindow();
    // The fixture must discriminate: with offset 0 every lookup would agree.
    expect(request.offset, "the bottom window must not start at index 0").toBeGreaterThan(0);

    const captured = LISTING.length - 1;
    expect(
      captured,
      "the captured index must be at or past the end of the window slice, or the old read would have worked by accident",
    ).toBeGreaterThanOrEqual(request.len);

    expect(rowAtListingIndex(rows, request.offset, captured)).toBe(LISTING[captured]);
    // The defect itself, so a future "simplification" back to the slice is
    // visibly wrong: the absolute index is not a position in the slice.
    expect(rows.at(captured), "the old absolute read finds nothing").toBeUndefined();
  });

  it("answers null for an index the window does not hold", () => {
    const { request, rows } = bottomWindow();

    expect(rowAtListingIndex(rows, request.offset, request.offset - 1)).toBeNull();
    expect(rowAtListingIndex(rows, request.offset, LISTING.length)).toBeNull();
    expect(rowAtListingIndex(rows, request.offset, request.offset)).toBe(LISTING[request.offset]);
    expect(rowAtListingIndex(rows, request.offset, LISTING.length - 1)).toBe(
      LISTING[LISTING.length - 1],
    );
    expect(rowAtListingIndex(LISTING, 0, 0)).toBe(LISTING[0]);
  });

  it("reads a window that starts at zero exactly as the slice does", () => {
    const rows = LISTING.slice(0, 103);
    expect(rowAtListingIndex(rows, 0, 2)).toBe(LISTING[2]);
    expect(rowAtListingIndex(rows, 0, 103)).toBeNull();
  });
});

describe("addressListingRow", () => {
  it("names the row when the window holds the captured index", () => {
    const { request, rows } = bottomWindow();
    const captured = LISTING.length - 1;

    expect(addressListingRow(rows, request.offset, captured, LISTING.length)).toEqual({
      kind: "row",
      row: LISTING[captured],
    });
  });

  it("asks for a reveal, not a suspend, when the row was scrolled out of the window", () => {
    // What Resume sees: the draft's captured row is far above the window the
    // pane now holds. "Not in this window" is not evidence the row is gone.
    const { request, rows } = bottomWindow();
    const captured = 2;
    expect(captured).toBeLessThan(request.offset);
    expect(LISTING[captured]).toBe("row-002");

    expect(addressListingRow(rows, request.offset, captured, LISTING.length)).toEqual({
      kind: "reveal",
    });
  });

  it("says missing only when the listing itself no longer reaches the index", () => {
    const rows = LISTING.slice(0, 103);

    expect(addressListingRow(rows, 0, LISTING.length, LISTING.length)).toEqual({
      kind: "missing",
    });
    expect(addressListingRow(rows, 0, LISTING.length + 5, LISTING.length)).toEqual({
      kind: "missing",
    });
    // Still in the listing, just not in this window: a reveal, never missing.
    expect(addressListingRow(rows, 0, 200, LISTING.length)).toEqual({ kind: "reveal" });
  });
});
