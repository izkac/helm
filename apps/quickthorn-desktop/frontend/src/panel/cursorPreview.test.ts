import { describe, expect, it } from "vitest";

import {
  absolutePreview,
  previewAccountsFor,
  previewCursorAbsolute,
  previewCursorStep,
  previewDisplayIndex,
  reconcilePreview,
  stepPreview,
  registerPreviewStepper,
  type CursorPreview,
} from "./cursorPreview";

const display = (preview: CursorPreview | null) => previewDisplayIndex(preview);

describe("the optimistic cursor preview", () => {
  it("crosses Compact column boundaries and stops after the last occupied column", () => {
    let preview: CursorPreview | null = null;
    for (const index of [1, 4, 7, 10, 2, 5, 8, 8]) {
      preview = stepPreview(preview, 9, 11, 3, true);
      expect(display(preview)).toBe(index);
    }
    for (const index of [5, 2, 10, 7, 4, 1, 9]) {
      preview = stepPreview(preview, 9, 11, -3, true);
      expect(display(preview)).toBe(index);
    }
    expect(display(stepPreview(null, 9, 11, 3))).toBe(10);
  });

  it("steps by any finite integer row delta and clamps against the fixture total", () => {
    const total = 73;
    expect(display(stepPreview(null, 19, total, 12))).toBe(31);
    expect(display(stepPreview(null, 19, total, -8))).toBe(11);
    expect(display(stepPreview(null, 69, total, 12))).toBe(total - 1);
  });

  it("rejects non-finite and fractional deltas", () => {
    const preview = stepPreview(null, 19, 73, 4);
    expect(stepPreview(preview, 19, 73, Number.POSITIVE_INFINITY)).toBe(preview);
    expect(stepPreview(preview, 19, 73, 1.5)).toBe(preview);
  });

  it("steps from the authoritative index when no preview is showing", () => {
    expect(display(stepPreview(null, 40, 1_000, 1))).toBe(41);
    expect(display(stepPreview(null, 40, 1_000, -1))).toBe(39);
  });

  it("chains steps from the previewed index, not the stale authoritative one", () => {
    // Three presses landed while core answered none: each step continues
    // from where the display is, which is what makes held keys glide.
    let preview: CursorPreview | null = null;
    preview = stepPreview(preview, 40, 1_000, 1);
    expect(display(preview)).toBe(41);
    preview = stepPreview(preview, 40, 1_000, 1);
    expect(display(preview)).toBe(42);
    preview = stepPreview(preview, 40, 1_000, -1);
    expect(display(preview)).toBe(41);
  });

  it("clamps at both listing ends", () => {
    expect(stepPreview(null, 0, 100, -1)).toBeNull();
    expect(display(stepPreview(stepPreview(null, 1, 100, -1), 1, 100, -1))).toBe(0);
    expect(display(stepPreview(null, 98, 100, 1))).toBe(99);
    const parked = stepPreview(null, 98, 100, 1);
    // Stepping past the edge changes nothing — same object, no re-render.
    expect(stepPreview(parked, 98, 100, 1)).toBe(parked);
  });

  it("stays inert without an authoritative anchor", () => {
    expect(stepPreview(null, null, 1_000, 1)).toBeNull();
    expect(stepPreview(null, undefined, 1_000, -1)).toBeNull();
  });

  it("stays inert in an empty listing", () => {
    expect(stepPreview(null, 0, 0, 1)).toBeNull();
  });

  it("keeps gliding while stale in-flight windows land behind the preview", () => {
    // The burst bug: hold Down from 43. Presses outrun round trips, so
    // every landed window still carries the PREVIOUS press's cursor. The
    // display must never move backward while those confirmations drain.
    let preview: CursorPreview | null = null;
    preview = stepPreview(preview, 43, 240, 1); // press → display 44
    preview = stepPreview(preview, 43, 240, 1); // press → display 45
    expect(display(preview)).toBe(45);

    // Window for press #1 lands: cursor 44. That confirms progress — it
    // must NOT clear the preview and snap the display back to 44.
    preview = reconcilePreview(preview!, 44);
    expect(display(preview)).toBe(45);

    preview = stepPreview(preview, 44, 240, 1); // press → display 46
    preview = reconcilePreview(preview!, 45); // window for press #2
    expect(display(preview)).toBe(46);

    // Final window catches up: preview fully confirmed, truth takes over.
    preview = reconcilePreview(preview!, 46);
    expect(preview).toBeNull();
  });

  it("ignores a window that predates the whole chain", () => {
    // A refetch issued before the first press can land mid-burst still
    // carrying the anchor index. It confirms nothing and refutes nothing.
    const preview = stepPreview(null, 43, 240, 1)!;
    expect(reconcilePreview(preview, 43)).toBe(preview);
  });

  it("re-reconciling an already-consumed confirmation changes nothing", () => {
    // The reconcile effect re-runs after consuming a landing; the same
    // authoritative index must then read as the chain's new anchor.
    let preview: CursorPreview | null = stepPreview(null, 43, 240, 1);
    preview = stepPreview(preview, 43, 240, 1); // expecting 44 then 45
    preview = reconcilePreview(preview!, 44);
    expect(reconcilePreview(preview!, 44)).toBe(preview);
    expect(display(preview)).toBe(45);
  });

  it("yields to any cursor move the chain did not predict", () => {
    // A click, a sort, a filter — another mover landed the cursor
    // somewhere the chain never promised. Authoritative truth wins.
    const preview = stepPreview(null, 43, 240, 1)!;
    expect(reconcilePreview(preview, 7)).toBeNull();
  });

  it("drains a reversed chain in dispatch order", () => {
    // Down, Down, Up queued before any answer: landings 44, 45, 44 must
    // each consume exactly one prediction, ending fully confirmed.
    let preview: CursorPreview | null = null;
    preview = stepPreview(preview, 43, 240, 1);
    preview = stepPreview(preview, 43, 240, 1);
    preview = stepPreview(preview, 43, 240, -1);
    expect(display(preview)).toBe(44);
    preview = reconcilePreview(preview!, 44);
    expect(display(preview)).toBe(44);
    preview = reconcilePreview(preview!, 45);
    expect(display(preview)).toBe(44);
    expect(reconcilePreview(preview!, 44)).toBeNull();
  });

  it("lets one combined authoritative landing consume page-sized preview steps", () => {
    const total = 211;
    let preview: CursorPreview | null = null;
    preview = stepPreview(preview, 40, total, 17);
    preview = stepPreview(preview, 40, total, 17);
    preview = stepPreview(preview, 40, total, 17);
    expect(display(preview)).toBe(40 + 3 * 17);

    expect(reconcilePreview(preview!, 40 + 3 * 17)).toBeNull();
  });

  it("replaces discarded queued deltas around an absorbed Home", () => {
    const total = 97;
    let preview: CursorPreview | null = null;
    preview = stepPreview(preview, 43, total, 1); // actual dispatch may land at 44
    preview = stepPreview(preview, 43, total, 5); // queued work Home discards
    preview = absolutePreview(preview, 43, total, "first", true, 1);
    preview = stepPreview(preview, 43, total, 3); // movement after Home

    expect(preview).toEqual({ start: 43, expected: [44, 0, 3] });
    preview = reconcilePreview(preview!, 44);
    expect(display(preview)).toBe(3);
    preview = reconcilePreview(preview!, 0);
    expect(display(preview)).toBe(3);
    expect(reconcilePreview(preview!, 3)).toBeNull();
  });

  it("drops every queued landing when no same-pane dispatch is in flight", () => {
    const total = 97;
    const queued = stepPreview(null, 43, total, 5);

    const preview = absolutePreview(queued, 43, total, "first", true);

    expect(preview).toEqual({ start: 43, expected: [0] });
  });

  it("targets the fixture-derived last row for End", () => {
    const total = 63;
    const preview = absolutePreview(null, 17, total, "last", false);
    expect(display(preview)).toBe(total - 1);
    expect(reconcilePreview(preview!, total - 1)).toBeNull();
  });

  it("does not preserve queued work when the in-flight move is parked at an edge", () => {
    const total = 41;
    // Up is the in-flight move from index 0, so it parks and creates no
    // preview landing. The visible 1 came from queued Down, which Home drops.
    let preview = stepPreview(null, 0, total, 1);
    preview = absolutePreview(preview, 0, total, "first", true, -1);
    preview = stepPreview(preview, 0, total, 2);

    expect(preview).toEqual({ start: 0, expected: [0, 2] });
    preview = reconcilePreview(preview!, 0);
    expect(display(preview)).toBe(2);
    expect(reconcilePreview(preview!, 2)).toBeNull();
  });

  it("routes relative and absolute preview transitions to the registered pane", () => {
    const seen: unknown[] = [];
    const unregister = registerPreviewStepper("left", {
      step: (delta, paging) => seen.push(["step", delta, paging]),
      absolute: (edge, discardQueued) =>
        seen.push(["absolute", edge, discardQueued]),
      discard: () => seen.push(["discard"]),
    });
    try {
      expect(previewCursorStep("left", 18)).toBe(true);
      expect(previewCursorStep("left", 18, true)).toBe(true);
      expect(previewCursorAbsolute("left", "first", true)).toBe(true);
      expect(previewCursorAbsolute("right", "last", false)).toBe(false);
      expect(seen).toEqual([
        ["step", 18, false],
        ["step", 18, true],
        ["absolute", "first", true],
      ]);
    } finally {
      unregister();
    }
  });
});

describe("landings a preview accounts for", () => {
  const chain: CursorPreview = { start: 10, expected: [30, 50] };

  it("covers the anchor and every promised step", () => {
    expect([10, 30, 50].map((index) => previewAccountsFor(chain, index))).toEqual([true, true, true]);
  });

  it("leaves any other landing to reveal as another mover", () => {
    expect(previewAccountsFor(chain, 40)).toBe(false);
    expect(previewAccountsFor(null, 10)).toBe(false);
  });
});
