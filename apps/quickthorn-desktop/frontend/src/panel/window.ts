/**
 * The windowing arithmetic behind the file panel.
 *
 * Pulled out as pure functions on purpose. The property that matters —
 * **what crosses the IPC boundary is a function of viewport size, never of
 * directory size** (ADR-0002) — is arithmetic, and arithmetic can be tested
 * without a DOM, a webview, or a real directory. Buried inside a component it
 * would only be testable by rendering, and a rendering test that happens to
 * pass on a 10-row fixture proves nothing about 100,000.
 */

/** Everything about the scroller that decides which rows are needed. */
export interface Viewport {
  sections?: import("./folderSections").SectionLayout;
  /** Visible height of the scrolling element, in CSS pixels. */
  heightPx: number;
  /** Current scroll position, in CSS pixels. */
  scrollTopPx: number;
  /** Height of one row, in CSS pixels — the `--row-height` token, or a
   * whole tile row in Thumbnails view. */
  rowHeightPx: number;
  /**
   * Entries per visual row: 1 in Details, the grid width in Thumbnails view.
   * Every count below stays in entries (what `Query::ListWindow` takes);
   * pixels are always whole visual rows, so offsets align to a grid row.
   */
  columns?: number;
}

/** Entries per visual row, at least 1. */
export function entriesPerRow(viewport: Viewport): number {
  return Math.max(1, Math.floor(viewport.columns ?? 1));
}

/** The visual row an entry index sits on. */
export function visualRowOf(index: number, viewport: Viewport): number {
  return viewport.sections?.slotOf(index) ?? Math.floor(index / entriesPerRow(viewport));
}

/** Visual rows `total` entries fill. */
export function visualRowCount(total: number, viewport: Viewport): number {
  return viewport.sections?.slots ?? Math.ceil(Math.max(0, total) / entriesPerRow(viewport));
}

/** Round an entry offset down to the first entry of its visual row. */
function alignToRow(offset: number, viewport: Viewport): number {
  const per = entriesPerRow(viewport);
  return Math.floor(offset / per) * per;
}

/** The last useful window start: rounded *up* to a row start, so a window
 * there still reaches the final, partly filled grid row. */
function maxWindowOffset(total: number, len: number, viewport: Viewport): number {
  const per = entriesPerRow(viewport);
  return Math.ceil(Math.max(0, total - len) / per) * per;
}

/** First visible entry: the first entry of the topmost (partly) visible row. */
export function firstVisibleEntry(viewport: Viewport): number {
  if (viewport.rowHeightPx <= 0) return 0;
  const slot = Math.floor(viewport.scrollTopPx / viewport.rowHeightPx);
  return viewport.sections?.entryAt(slot) ?? slot * entriesPerRow(viewport);
}

/** A bounded read, in the shape `Query::ListWindow` takes. */
export interface WindowRequest {
  offset: number;
  len: number;
}

/**
 * Rows fetched above and below the viewport.
 *
 * Enough that a flick does not outrun the fetch, small enough that the
 * request stays bounded. Fixed rather than proportional to the directory:
 * proportional would make a large directory cost more per query, which is
 * precisely the coupling ADR-0002 forbids.
 */
export const OVERSCAN_ROWS = 40;

/** Hard R2 budget: one desktop listing query never asks for more rows. */
export const MAX_PAGE_WINDOW_ROWS = 200;

/** Full rows kept between the core cursor and either viewport edge. */
export const CURSOR_SCROLL_MARGIN_ROWS = 1;

/**
 * How many rows a viewport of this height needs to be covered.
 *
 * `ceil` plus one: a viewport whose height is not an exact multiple of the
 * row height shows a partial row at each end, and both must be filled or the
 * user sees blank slivers while scrolling.
 */
export function visibleRowCount(viewport: Viewport): number {
  if (viewport.rowHeightPx <= 0) {
    return 0;
  }
  return (Math.ceil(viewport.heightPx / viewport.rowHeightPx) + 1) * entriesPerRow(viewport);
}

/**
 * The page size `cursor.page_up`/`cursor.page_down` move by.
 *
 * Core has no notion of viewport geometry — `PageArgs.rows` is
 * frontend-supplied (see its doc comment in `command/args.rs`), and a bare
 * chord dispatch defaults it to 1, which is "PgUp moves one row". The count
 * of *fully* visible rows is the honest page: `visibleRowCount` overshoots
 * on purpose (it must cover partial rows at both edges), but paging by it
 * would skip rows the user never saw.
 */
export function pageRowCount(viewport: Viewport): number {
  if (viewport.rowHeightPx <= 0) {
    return 1;
  }
  const slots = Math.floor(viewport.heightPx / viewport.rowHeightPx);
  if (viewport.sections) {
    const first = Math.floor(viewport.scrollTopPx / viewport.rowHeightPx);
    const { entryAt } = viewport.sections;
    return Math.max(1, entryAt(first + slots) - entryAt(first + 1));
  }
  return Math.max(1, slots) * entriesPerRow(viewport);
}

/**
 * The window to request for the current scroll position.
 *
 * `len` depends only on the viewport and the overscan. `offset` depends on
 * where we are and how many entries exist, and is clamped so the last screen
 * of a directory still asks for a full window rather than a truncated one.
 */
export function windowFor(viewport: Viewport, total: number): WindowRequest {
  const visible = visibleRowCount(viewport);
  const len = visible + OVERSCAN_ROWS * 2;

  if (viewport.rowHeightPx <= 0 || total <= 0) {
    return { offset: 0, len };
  }

  const firstVisible = firstVisibleEntry(viewport);
  const desired = firstVisible - OVERSCAN_ROWS;
  // Never past the point where a full window still fits, and never negative.
  const maxOffset = maxWindowOffset(total, len, viewport);
  const offset = alignToRow(Math.min(Math.max(0, desired), maxOffset), viewport);
  return { offset, len };
}

/**
 * What a newly opened folder shows first: only the rows on screen. Drawing the
 * overscan with them takes three times as long; the panel adds it right after
 * the first paint.
 */
export function firstScreenFor(viewport: Viewport, total: number): WindowRequest {
  const len = visibleRowCount(viewport);
  if (viewport.rowHeightPx <= 0 || total <= 0) return { offset: 0, len };
  const offset = Math.min(firstVisibleEntry(viewport), maxWindowOffset(total, len, viewport));
  return { offset: alignToRow(offset, viewport), len };
}

/**
 * A bounded, direction-biased window for rapid PageUp/PageDown travel.
 *
 * Paging consumes whole viewports, so symmetric overscan can be exhausted
 * before one query returns. Keep one viewport behind the current view and
 * use the remaining R2 row budget ahead.
 */
export function pageWindowFor(
  viewport: Viewport,
  total: number,
  direction: 1 | -1,
): WindowRequest {
  const ordinary = windowFor(viewport, total);
  const visible = visibleRowCount(viewport);
  const len = Math.min(
    MAX_PAGE_WINDOW_ROWS,
    Math.max(ordinary.len, visible * 5),
  );
  if (viewport.rowHeightPx <= 0 || total <= 0) {
    return { offset: 0, len };
  }

  const firstVisible = firstVisibleEntry(viewport);
  const context = Math.min(visible, Math.max(0, len - visible));
  const desired = direction === 1
    ? firstVisible - context
    : firstVisible + visible + context - len;
  const maxOffset = maxWindowOffset(total, len, viewport);
  return { offset: alignToRow(Math.min(Math.max(0, desired), maxOffset), viewport), len };
}

/**
 * Is a re-fetch needed to render `viewport`, given what we already hold?
 *
 * Scrolling within the overscan needs no round trip — that is what the
 * overscan is for. Without this the panel would issue a query per scroll
 * event, which on a trackpad is dozens per second and would put the R2
 * roundtrip budget on the critical path of every frame.
 */
export function needsRefetch(
  viewport: Viewport,
  total: number,
  held: WindowRequest | null,
): boolean {
  if (held === null) {
    return true;
  }
  const wanted = windowFor(viewport, total);
  if (wanted.len > held.len) {
    return true;
  }
  const firstVisible = firstVisibleEntry(viewport);
  const lastVisible = firstVisible + visibleRowCount(viewport);
  // Everything the user can see must already be inside the held window; the
  // moment either edge escapes it, the held rows cannot cover the screen.
  return firstVisible < held.offset || lastVisible > held.offset + held.len;
}

/** Start the next directional page window while two viewports remain. */
export function needsPagePrefetch(
  viewport: Viewport,
  total: number,
  held: WindowRequest | null,
  direction: 1 | -1,
): boolean {
  if (held === null) return true;
  const wanted = pageWindowFor(viewport, total, direction);
  if (wanted.len > held.len) return true;

  const firstVisible = firstVisibleEntry(viewport);
  const visible = visibleRowCount(viewport);
  const lastVisible = firstVisible + visible;
  const heldEnd = held.offset + held.len;
  const lead = visible * 2;
  if (direction === 1) {
    return heldEnd < total && heldEnd - lastVisible < lead;
  }
  return held.offset > 0 && firstVisible - held.offset < lead;
}

/**
 * Clamp a scroll target so the viewport stays on rows the panel has drawn.
 *
 * Keyboard movement scrolls on the keypress, but the rows for the new place
 * arrive a round trip and a frame or two later. Under held PgUp/PgDn that
 * scroll outran the rendered window and the pane flashed blank. Clamped, a
 * late window shows as a brief pause on real rows; the glide continues when
 * the next window lands. With nothing held yet there is nothing to protect.
 */
export function scrollTopWithinRows(
  targetPx: number,
  viewport: Viewport,
  held: WindowRequest | null,
  renderedRows: number,
): number {
  if (held === null || renderedRows <= 0 || viewport.rowHeightPx <= 0) {
    return targetPx;
  }
  // All intervening headings are available, even if the adjacent entries
  // are outside the held window.
  const first = viewport.sections && held.offset > 0
    ? viewport.sections.slotOf(held.offset - 1) + 1
    : held.offset === 0 ? 0 : visualRowOf(held.offset, viewport);
  const top = first * viewport.rowHeightPx;
  const end = held.offset + renderedRows;
  const bottom = (viewport.sections ? viewport.sections.slotOf(end)
    : visualRowCount(end, viewport)) * viewport.rowHeightPx;
  return Math.min(Math.max(targetPx, top), Math.max(top, bottom - viewport.heightPx));
}

/** One row, positioned in the full listing rather than within the window. */
export interface PlacedRow<T> {
  row: T;
  /** Index in the current view — what `cursor_index` is measured against. */
  index: number;
  isCursor: boolean;
}

/**
 * Pair each fetched row with its absolute index and whether the cursor is on
 * it.
 *
 * The cursor comes from `WindowResult.cursor_index`, which core measures
 * against the **current view** (post sort and filter). The panel never tracks
 * a cursor of its own: a locally-held index is right until a sort reorders
 * the view underneath it, and then it silently points at a different file —
 * the same aliasing hazard ADR-0011 records for `EntryId`s.
 */
export function placeRows<T>(
  rows: readonly T[],
  offset: number,
  cursorIndex: number | null | undefined,
): PlacedRow<T>[] {
  return rows.map((row, i) => {
    const index = offset + i;
    return { row, index, isCursor: cursorIndex != null && cursorIndex === index };
  });
}

/**
 * The row at an absolute listing index, or `null` when this window omits it.
 *
 * A `Query::ListWindow` answer is a bounded slice that begins at the request's
 * `offset`, so `rows[i]` is the entry at listing index `offset + i` — not at
 * `i`. Reading a window by an absolute index (`rows.at(index)`) is therefore
 * correct only while the offset happens to be zero: past the first screen it
 * returns a *different* row, and past the slice it returns nothing. The cursor's
 * index and a rename draft's captured index are both absolute, so both are
 * resolved through here.
 */
export function rowAtListingIndex<T>(
  rows: readonly T[],
  offset: number,
  index: number,
): T | null {
  const relative = index - offset;
  if (relative < 0 || relative >= rows.length) {
    return null;
  }
  return rows[relative] ?? null;
}

/**
 * Where a rename draft's captured row is, from one rendered window's point of
 * view.
 *
 * - `row` — the window holds the captured index, so there is evidence to act
 *   on.
 * - `reveal` — the listing still reaches that index but this window does not
 *   hold it: the row was scrolled out of the rendered slice, which is what
 *   scrolling an open editor away looks like. The pane must move the listing
 *   back before anything can be said about the row — it is *not* evidence the
 *   row is gone, and suspending on it is what stranded Resume.
 * - `missing` — the index is past the listing's own end, the one answer that
 *   really means the captured row is no longer there.
 */
export type ListingRowAddress<T> =
  | { kind: "row"; row: T }
  | { kind: "reveal" }
  | { kind: "missing" };

/** Address `index` against one window — see {@link ListingRowAddress}. */
export function addressListingRow<T>(
  rows: readonly T[],
  offset: number,
  index: number,
  total: number,
): ListingRowAddress<T> {
  const row = rowAtListingIndex(rows, offset, index);
  if (row != null) {
    return { kind: "row", row };
  }
  return index < total ? { kind: "reveal" } : { kind: "missing" };
}

/**
 * Scroll offset that reveals `cursorIndex` with minimum viewport movement.
 *
 * The viewport stays fixed while the cursor is inside the symmetric safe
 * region. Crossing either edge moves only far enough to restore a one-row
 * margin. A short viewport reduces both margins equally, and `total` clamps
 * the result at listing boundaries.
 */
export function scrollTopToRevealCursor(
  cursorIndex: number,
  viewport: Viewport,
  total: number,
): number {
  if (viewport.rowHeightPx <= 0 || cursorIndex < 0 || total <= 0) {
    return viewport.scrollTopPx;
  }
  const rowTop = visualRowOf(cursorIndex, viewport) * viewport.rowHeightPx;
  const rowBottom = rowTop + viewport.rowHeightPx;
  const viewTop = viewport.scrollTopPx;
  const viewBottom = viewTop + viewport.heightPx;
  const marginPx = Math.max(
    0,
    Math.min(
      CURSOR_SCROLL_MARGIN_ROWS * viewport.rowHeightPx,
      (viewport.heightPx - viewport.rowHeightPx) / 2,
    ),
  );

  // Prefer keeping the cursor below a pinned heading in very short panes.
  const space = Math.max(0, viewport.heightPx - viewport.rowHeightPx);
  const above = viewport.sections ? Math.min(viewport.rowHeightPx, space) : marginPx;
  const below = Math.min(marginPx, space - above);
  let next: number;
  if (rowTop < viewTop + above) {
    next = rowTop - above;
  } else if (rowBottom > viewBottom - below) {
    next = rowBottom + below - viewport.heightPx;
  } else {
    next = viewTop;
  }

  const maxScroll = Math.max(0, visualRowCount(total, viewport) * viewport.rowHeightPx - viewport.heightPx);
  return Math.min(Math.max(0, next), maxScroll);
}
