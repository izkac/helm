import { describe, expect, it } from "vitest";

import type { PaneChromeSnapshot, WindowResult } from "../generated/api";
import { decideCursorReveal } from "./cursorReveal";

const chrome = (overrides: Partial<PaneChromeSnapshot> = {}): PaneChromeSnapshot => ({
  breadcrumbs: [],
  filter: null,
  listing_kind: "directory",
  path: "/fixture",
  provider_kind: "Local",
  provider_label: "Local",
  sort_direction: "Asc",
  sort_key: "Name",
  ...overrides,
});

const windowResult = (cursorIndex: number | null): WindowResult => ({
  complete: true,
  cursor_index: cursorIndex,
  enumeration_phase: "Complete",
  generation: 1,
  listing_error: null,
  rows: [],
  total: 200,
});

describe("cursor reveal projection identity", () => {
  it("suppresses a same-listing bounded refresh and preserves comparison across no-window gaps", () => {
    const initial = decideCursorReveal(undefined, 7, chrome(), windowResult(12));
    expect(initial.revealCursorIndex).toBe(12);
    expect(initial).not.toHaveProperty("direction");

    const refresh = decideCursorReveal(initial.next, 7, chrome(), windowResult(12));
    expect(refresh).toEqual({ next: initial.next, revealCursorIndex: null });

    const gap = decideCursorReveal(initial.next, 7, chrome(), null);
    expect(gap).toEqual({ next: initial.next, revealCursorIndex: null });
    expect(decideCursorReveal(gap.next, 7, chrome(), windowResult(12))).toEqual(refresh);
  });

  it("reveals any nonzero same-listing cursor delta without tracking direction", () => {
    const initial = decideCursorReveal(undefined, 7, chrome(), windowResult(20));
    const skippedDown = decideCursorReveal(initial.next, 7, chrome(), windowResult(27));
    const skippedUp = decideCursorReveal(skippedDown.next, 7, chrome(), windowResult(18));

    expect(skippedDown.revealCursorIndex).toBe(27);
    expect(skippedUp.revealCursorIndex).toBe(18);
    expect(skippedDown).not.toHaveProperty("direction");
    expect(skippedUp).not.toHaveProperty("direction");
  });

  it("reveals each landed projection after a reversal without directional state", () => {
    const initial = decideCursorReveal(undefined, 7, chrome(), windowResult(20));
    const down = decideCursorReveal(initial.next, 7, chrome(), windowResult(21));
    const reversedUp = decideCursorReveal(down.next, 7, chrome(), windowResult(20));
    const reversedDown = decideCursorReveal(reversedUp.next, 7, chrome(), windowResult(21));

    expect(down.revealCursorIndex).toBe(21);
    expect(reversedUp.revealCursorIndex).toBe(20);
    expect(reversedDown.revealCursorIndex).toBe(21);
    expect(down).not.toHaveProperty("direction");
    expect(reversedUp).not.toHaveProperty("direction");
    expect(reversedDown).not.toHaveProperty("direction");
  });

  it("invalidates comparison on an actual null cursor so the same index reveals when restored", () => {
    const initial = decideCursorReveal(undefined, 7, chrome(), windowResult(12));
    const withoutCursor = decideCursorReveal(initial.next, 7, chrome({ filter: "no-match" }), windowResult(null));
    expect(withoutCursor).toEqual({ next: undefined, revealCursorIndex: null });

    const restored = decideCursorReveal(withoutCursor.next, 7, chrome(), windowResult(12));
    expect(restored.revealCursorIndex).toBe(12);
    expect(restored).not.toHaveProperty("direction");
    expect(restored.next).toBeDefined();
  });

  it.each([
    ["tab", 8, chrome()],
    ["path", 7, chrome({ path: "/other" })],
    ["filter", 7, chrome({ filter: "needle" })],
    ["sort key", 7, chrome({ sort_key: "Size" })],
    ["sort direction", 7, chrome({ sort_direction: "Desc" })],
    ["listing kind", 7, chrome({ listing_kind: "find_results" })],
  ])("reveals the same numeric index when %s changes", (_label, tab, nextChrome) => {
    const initial = decideCursorReveal(undefined, 7, chrome(), windowResult(12));
    const changed = decideCursorReveal(initial.next, tab, nextChrome, windowResult(12));
    expect(changed.revealCursorIndex).toBe(12);
    expect(changed).not.toHaveProperty("direction");
    expect(changed.next).not.toEqual(initial.next);
  });

  it.each([
    ["root", { root: "/other", pattern: "*.rs", total: 12 }],
    ["pattern", { root: "/fixture", pattern: "*.md", total: 12 }],
  ])("reveals the same numeric index when the find-results %s changes", (_label, findResults) => {
    const initialChrome = chrome({
      find_results: { root: "/fixture", pattern: "*.rs", total: 12 },
      listing_kind: "find_results",
    });
    const initial = decideCursorReveal(undefined, 7, initialChrome, windowResult(12));
    const changed = decideCursorReveal(
      initial.next,
      7,
      chrome({ find_results: findResults, listing_kind: "find_results" }),
      windowResult(12),
    );

    expect(changed.revealCursorIndex).toBe(12);
    expect(changed).not.toHaveProperty("direction");
    expect(changed.next).not.toEqual(initial.next);
  });

  it("suppresses a streamed find-results hit-count update", () => {
    const initialChrome = chrome({
      find_results: { root: "/fixture", pattern: "*.rs", total: 12 },
      listing_kind: "find_results",
    });
    const initial = decideCursorReveal(undefined, 7, initialChrome, windowResult(12));
    const streamed = decideCursorReveal(
      initial.next,
      7,
      chrome({
        find_results: { root: "/fixture", pattern: "*.rs", total: 13 },
        listing_kind: "find_results",
      }),
      windowResult(12),
    );

    expect(streamed).toEqual({ next: initial.next, revealCursorIndex: null });
  });
});
