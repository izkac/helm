import { describe, expect, it } from "vitest";

import { isQuickViewPreviewFocusTarget } from "./quickview";

/**
 * Focused quick-view preview (Total-Commander-style click-to-focus,
 * quick-view-focus-and-rich-preview): the narrow, testable predicate
 * `routeKeyDown` uses to tell whether a keydown's target sits inside the
 * quick-view preview scroller. Deliberately keyed off the same
 * `data-testid` the search-input predicate above already uses (precedent:
 * `isQuickViewEditableShortcut`), not a DOM query — so it can be exercised
 * here with a plain fake element, no DOM.
 */
describe("isQuickViewPreviewFocusTarget", () => {
  it("is true for the quick-view scroller itself", () => {
    const scroller = {
      closest: (selector: string) =>
        selector === '[data-testid="quick-view-scroller"]' ? scroller : null,
    };
    expect(isQuickViewPreviewFocusTarget(scroller)).toBe(true);
  });

  it("is true for a descendant of the quick-view scroller", () => {
    const scroller = { matched: true };
    const row = {
      closest: (selector: string) =>
        selector === '[data-testid="quick-view-scroller"]' ? scroller : null,
    };
    expect(isQuickViewPreviewFocusTarget(row)).toBe(true);
  });

  it("is false for the F3 viewer scroller — a different surface entirely", () => {
    const viewerScroller = {
      closest: (selector: string) =>
        selector === '[data-testid="viewer-scroller"]' ? viewerScroller : null,
    };
    expect(isQuickViewPreviewFocusTarget(viewerScroller)).toBe(false);
  });

  it("is false for a target with no closest() (not an Element)", () => {
    expect(isQuickViewPreviewFocusTarget(null)).toBe(false);
    expect(isQuickViewPreviewFocusTarget(undefined)).toBe(false);
    expect(isQuickViewPreviewFocusTarget({})).toBe(false);
  });
});
