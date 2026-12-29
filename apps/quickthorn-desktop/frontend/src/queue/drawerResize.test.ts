import { describe, expect, it } from "vitest";

import {
  DEFAULT_HEIGHT_RATIO,
  KEYBOARD_HEIGHT_STEP_PX,
  MAX_HEIGHT_RATIO,
  MIN_DRAWER_HEIGHT_PX,
  MIN_PANE_HEIGHT_PX,
  clampDrawerHeight,
  defaultDrawerHeight,
  maxDrawerHeight,
  pointerToDrawerHeight,
  transitionDrawerResize,
  type DrawerResizeAction,
  type DrawerResizeState,
} from "./drawerResize";

function expectedMax(clientHeight: number): number {
  return Math.max(
    MIN_DRAWER_HEIGHT_PX,
    Math.min(clientHeight * MAX_HEIGHT_RATIO, clientHeight - MIN_PANE_HEIGHT_PX),
  );
}

function expectedClamp(px: number, clientHeight: number): number {
  return Math.min(expectedMax(clientHeight), Math.max(MIN_DRAWER_HEIGHT_PX, Math.round(px)));
}

function state(livePx: number, dragging = false): DrawerResizeState {
  return { livePx, dragging };
}

function apply(current: DrawerResizeState, action: DrawerResizeAction) {
  return transitionDrawerResize(current, action);
}

describe("drawer resize constants", () => {
  it("defaults to roughly 40% of the client height, capped so the panes keep useful rows", () => {
    expect(DEFAULT_HEIGHT_RATIO).toBe(0.4);
    expect(MAX_HEIGHT_RATIO).toBeLessThan(1);
    expect(MIN_PANE_HEIGHT_PX).toBeGreaterThan(0);
  });
});

describe("maxDrawerHeight / clampDrawerHeight — bounded so file panes keep useful rows", () => {
  it.each([768, 900, 1200])("caps at MAX_HEIGHT_RATIO or leaves at least MIN_PANE_HEIGHT_PX, whichever is smaller (clientHeight=%s)", (clientHeight) => {
    expect(maxDrawerHeight(clientHeight)).toBe(expectedMax(clientHeight));
  });

  it("never returns less than MIN_DRAWER_HEIGHT_PX even on a very short window", () => {
    expect(maxDrawerHeight(200)).toBe(MIN_DRAWER_HEIGHT_PX);
  });

  it.each([
    { px: 50, clientHeight: 800 },
    { px: 900, clientHeight: 800 },
    { px: 320, clientHeight: 800 },
  ])("clamps $px within [MIN_DRAWER_HEIGHT_PX, max] for clientHeight=$clientHeight", ({ px, clientHeight }) => {
    expect(clampDrawerHeight(px, clientHeight)).toBe(expectedClamp(px, clientHeight));
  });
});

describe("defaultDrawerHeight — roughly 40% of the client height", () => {
  it.each([768, 1024])("is clientHeight * DEFAULT_HEIGHT_RATIO, clamped (clientHeight=%s)", (clientHeight) => {
    expect(defaultDrawerHeight(clientHeight)).toBe(expectedClamp(clientHeight * DEFAULT_HEIGHT_RATIO, clientHeight));
  });
});

describe("pointerToDrawerHeight — the handle sits at the drawer's top edge; height grows as the pointer moves up", () => {
  it.each([
    { clientY: 400, containerBottom: 700, clientHeight: 900 },
    { clientY: 650, containerBottom: 700, clientHeight: 900 },
  ])("is containerBottom - clientY, clamped", ({ clientY, containerBottom, clientHeight }) => {
    expect(pointerToDrawerHeight(clientY, containerBottom, clientHeight)).toBe(
      expectedClamp(containerBottom - clientY, clientHeight),
    );
  });
});

describe("drawer resize transitions", () => {
  const clientHeight = 900;

  it("previews any number of drag positions without persistence", () => {
    const begun = apply(state(defaultDrawerHeight(clientHeight)), { type: "drag.begin" });
    expect(begun).toEqual({ state: state(defaultDrawerHeight(clientHeight), true) });

    const first = apply(begun.state, { type: "drag.preview", px: 50, clientHeight });
    expect(first).toEqual({ state: state(expectedClamp(50, clientHeight), true) });

    const second = apply(first.state, { type: "drag.preview", px: 5000, clientHeight });
    expect(second).toEqual({ state: state(expectedClamp(5000, clientHeight), true) });
  });

  it("a preview while not dragging is a no-op", () => {
    const notDragging = state(300, false);
    expect(apply(notDragging, { type: "drag.preview", px: 500, clientHeight })).toEqual({
      state: notDragging,
    });
  });

  it.each(["drag.finish", "drag.cancel"] as const)(
    "%s persists the live height exactly once and ends the drag",
    (type) => {
      const finalPx = 420;
      const completed = apply(state(finalPx, true), { type });
      expect(completed).toEqual({
        state: state(finalPx, false),
        effect: { type: "persist", px: finalPx },
      });
      expect(apply(completed.state, { type })).toEqual({ state: completed.state });
    },
  );

  it.each([
    { key: "ArrowUp", current: 400, expected: expectedClamp(400 + KEYBOARD_HEIGHT_STEP_PX, clientHeight) },
    { key: "ArrowDown", current: 400, expected: expectedClamp(400 - KEYBOARD_HEIGHT_STEP_PX, clientHeight) },
    { key: "Home", current: 400, expected: MIN_DRAWER_HEIGHT_PX },
    { key: "End", current: 400, expected: expectedMax(clientHeight) },
    { key: "Enter", current: 100, expected: defaultDrawerHeight(clientHeight) },
  ])("$key moves $current to the expected height and requests immediate persistence", ({ key, current, expected }) => {
    expect(apply(state(current), { type: "key", key, clientHeight })).toEqual({
      state: state(expected),
      effect: { type: "persist", px: expected },
    });
  });

  it("preserves state and has no effect for an unsupported key", () => {
    const current = state(500);
    expect(apply(current, { type: "key", key: "PageDown", clientHeight })).toEqual({ state: current });
  });
});
