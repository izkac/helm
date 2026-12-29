import type { PaneChromeSnapshot, WindowResult } from "../generated/api";

export interface CursorRevealIdentity {
  cursorIndex: number;
  filter: string | null;
  findPattern: string | null;
  findRoot: string | null;
  listingKind: string | null;
  path: string;
  sortDirection: string;
  sortKey: string;
  tab: number;
}

export interface CursorRevealDecision {
  next: CursorRevealIdentity | undefined;
  revealCursorIndex: number | null;
}

export function sameListingIdentity(left: CursorRevealIdentity, right: CursorRevealIdentity): boolean {
  return left.filter === right.filter
    && left.findPattern === right.findPattern
    && left.findRoot === right.findRoot
    && left.listingKind === right.listingKind
    && left.path === right.path
    && left.sortDirection === right.sortDirection
    && left.sortKey === right.sortKey
    && left.tab === right.tab;
}

/** Decide whether one atomic core pane projection represents a new cursor placement. */
export function decideCursorReveal(
  previous: CursorRevealIdentity | undefined,
  tab: number,
  chrome: PaneChromeSnapshot | null | undefined,
  window: WindowResult | null | undefined,
): CursorRevealDecision {
  // A tab transition briefly has no stored projection. Preserve comparison
  // until its next atomic chrome/window pair lands.
  if (chrome == null || window == null) {
    return { next: previous, revealCursorIndex: null };
  }
  // This is a real core answer, not a transient gap. If a filter hides the
  // cursor, the same numeric index must be treated as new when it reappears.
  if (window.cursor_index == null) {
    return { next: undefined, revealCursorIndex: null };
  }

  const next: CursorRevealIdentity = {
    cursorIndex: window.cursor_index,
    filter: chrome.filter ?? null,
    findPattern: chrome.find_results?.pattern ?? null,
    findRoot: chrome.find_results?.root ?? null,
    listingKind: chrome.listing_kind ?? null,
    path: chrome.path,
    sortDirection: chrome.sort_direction,
    sortKey: chrome.sort_key,
    tab,
  };
  if (previous != null && sameListingIdentity(previous, next)) {
    if (previous.cursorIndex === next.cursorIndex) {
      return { next: previous, revealCursorIndex: null };
    }
    return { next, revealCursorIndex: next.cursorIndex };
  }
  return { next, revealCursorIndex: next.cursorIndex };
}
