import { describe, expect, it } from "vitest";
import { handleContextMenuKey, openContextMenuController } from "./contextMenuKeyboard";

describe("context-menu keyboard controller", () => {
  it("focuses the first available item when opened", () => {
    expect(openContextMenuController(4)).toEqual({ focusedIndex: 0 });
    expect(openContextMenuController(0)).toEqual({ focusedIndex: null });
  });

  it("wraps ArrowDown and ArrowUp through the available items", () => {
    expect(handleContextMenuKey({ focusedIndex: 3 }, "ArrowDown", 4)).toEqual({
      state: { focusedIndex: 0 },
      request: null,
    });
    expect(handleContextMenuKey({ focusedIndex: 0 }, "ArrowUp", 4)).toEqual({
      state: { focusedIndex: 3 },
      request: null,
    });
  });

  it("moves Home and End to the bounds", () => {
    expect(handleContextMenuKey({ focusedIndex: 2 }, "Home", 4).state.focusedIndex).toBe(0);
    expect(handleContextMenuKey({ focusedIndex: 1 }, "End", 4).state.focusedIndex).toBe(3);
  });

  it("requests activation for Enter and Space", () => {
    for (const key of ["Enter", " "]) {
      expect(handleContextMenuKey({ focusedIndex: 2 }, key, 4)).toEqual({
        state: { focusedIndex: 2 },
        request: { type: "activate", index: 2 },
      });
    }
  });

  it("requests close and focus restoration for Escape", () => {
    expect(handleContextMenuKey({ focusedIndex: 1 }, "Escape", 4)).toEqual({
      state: { focusedIndex: 1 },
      request: { type: "close", restoreFocus: true },
    });
  });

  it("leaves state unchanged for other keys and empty menus", () => {
    const state = { focusedIndex: 2 };
    expect(handleContextMenuKey(state, "Tab", 4)).toEqual({ state, request: null });
    expect(handleContextMenuKey({ focusedIndex: null }, "ArrowDown", 0)).toEqual({
      state: { focusedIndex: null },
      request: null,
    });
  });
});
