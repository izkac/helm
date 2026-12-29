import { describe, expect, it } from "vitest";

import {
  QUICKTHORN_DRAG_MIME,
  beginDrag,
  clearDrag,
  decideDrop,
  emptyDragState,
  type DropRequest,
} from "./dragDrop";

const source = { pane: "left" as const, tab: 41, index: 7, generation: 313 };
const destination = { pane: "right" as const, tab: 92 };
const internalTypes = ["text/plain", QUICKTHORN_DRAG_MIME];

function request(overrides: Partial<DropRequest> = {}): DropRequest {
  return {
    ...destination,
    types: internalTypes,
    ctrlKey: false,
    shiftKey: false,
    ...overrides,
  };
}

describe("in-app drag decisions", () => {
  it("accepts only a live Quickthorn-internal drag into the opposite pane", () => {
    const live = beginDrag(emptyDragState(), source);

    expect(decideDrop(live, request())).toEqual({
      sourcePane: source.pane,
      sourceTab: source.tab,
      sourceIndex: source.index,
      sourceGeneration: source.generation,
      destinationPane: destination.pane,
      destinationTab: destination.tab,
      effect: "copy",
    });
    expect(decideDrop(emptyDragState(), request())).toBeNull();
    expect(decideDrop(live, request({ types: ["text/plain"] }))).toBeNull();
    expect(decideDrop(beginDrag(emptyDragState(), { ...source, tab: Number.NaN }), request())).toBeNull();
    expect(decideDrop(beginDrag(emptyDragState(), { ...source, generation: -1 }), request())).toBeNull();
    expect(decideDrop(live, request({ tab: -1 }))).toBeNull();
    expect(decideDrop(live, request({ pane: source.pane }))).toBeNull();
  });

  it.each([
    [{ ctrlKey: false, shiftKey: false }, "copy"],
    [{ ctrlKey: true, shiftKey: false }, "copy"],
    [{ ctrlKey: false, shiftKey: true }, "move"],
    [{ ctrlKey: true, shiftKey: true }, "copy"],
  ] as const)("maps modifiers %o to %s", (modifiers, effect) => {
    expect(decideDrop(beginDrag(emptyDragState(), source), request(modifiers))?.effect).toBe(effect);
  });

  it("clears captured source and target state on every terminal path", () => {
    const active = beginDrag(emptyDragState(), source);

    for (const terminal of ["drop", "end", "cancel", "refuse", "failure"] as const) {
      expect(clearDrag(active, terminal)).toEqual(emptyDragState());
    }
  });
});
