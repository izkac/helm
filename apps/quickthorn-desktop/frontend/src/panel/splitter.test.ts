import { describe, expect, it } from "vitest";

import {
  DEFAULT_SPLIT_PERCENT,
  KEYBOARD_SPLIT_STEP,
  MAX_SPLIT_PERCENT,
  MIN_SPLIT_PERCENT,
  pointerToSplitPercent,
  transitionSplitter,
  type SplitterAction,
  type SplitterState,
} from "./splitter";

const expectedLimits = {
  min: 5 * 5,
  max: 3 * 25,
  defaultValue: 10 * 5,
  keyboardStep: 1 + 1,
};

function expectedPointerPercent(
  clientX: number,
  containerLeft: number,
  containerWidth: number,
): number {
  const rounded = Math.round(
    ((clientX - containerLeft) / containerWidth) * 100,
  );
  return Math.min(expectedLimits.max, Math.max(expectedLimits.min, rounded));
}

function state(
  livePercent = expectedLimits.defaultValue,
  dragging = false,
): SplitterState {
  return { livePercent, dragging };
}

function apply(
  current: SplitterState,
  action: SplitterAction,
): ReturnType<typeof transitionSplitter> {
  return transitionSplitter(current, action);
}

describe("splitter constants", () => {
  it("publishes the bounded default and keyboard step", () => {
    expect(MIN_SPLIT_PERCENT).toBe(expectedLimits.min);
    expect(MAX_SPLIT_PERCENT).toBe(expectedLimits.max);
    expect(DEFAULT_SPLIT_PERCENT).toBe(expectedLimits.defaultValue);
    expect(KEYBOARD_SPLIT_STEP).toBe(expectedLimits.keyboardStep);
  });
});

describe("pointerToSplitPercent", () => {
  it.each([
    { clientX: 337, left: 113, width: 640 },
    { clientX: 912, left: 87, width: 1_100 },
    { clientX: -280, left: 120, width: 800 },
    { clientX: 1_940, left: 140, width: 900 },
  ])(
    "rounds and clamps clientX=$clientX in varied geometry",
    ({ clientX, left, width }) => {
      expect(pointerToSplitPercent(clientX, left, width)).toBe(
        expectedPointerPercent(clientX, left, width),
      );
    },
  );

  it.each([0, -37])("rejects non-positive container width %s", (width) => {
    expect(() => pointerToSplitPercent(240, 80, width)).toThrow(RangeError);
  });
});

describe("splitter transitions", () => {
  it("previews any number of drag positions without persistence", () => {
    const begun = apply(state(), { type: "drag.begin" });
    expect(begun).toEqual({ state: state(expectedLimits.defaultValue, true) });

    const firstPreviewValue = expectedLimits.min - 19;
    const first = apply(begun.state, {
      type: "drag.preview",
      percent: firstPreviewValue,
    });
    expect(first).toEqual({ state: state(expectedLimits.min, true) });

    const secondPreviewValue = expectedLimits.max - 8.4;
    const second = apply(first.state, {
      type: "drag.preview",
      percent: secondPreviewValue,
    });
    expect(second).toEqual({
      state: state(Math.round(secondPreviewValue), true),
    });
  });

  it.each(["drag.finish", "drag.cancel"] as const)(
    "%s persists the final integer exactly once and ends the drag",
    (type) => {
      const finalValue = expectedLimits.defaultValue + 13;
      const completed = apply(state(finalValue, true), { type });

      expect(completed).toEqual({
        state: state(finalValue, false),
        effect: { type: "persist", percent: finalValue },
      });
      expect(apply(completed.state, { type })).toEqual({
        state: completed.state,
      });
    },
  );

  it.each([
    {
      key: "ArrowLeft",
      current: expectedLimits.defaultValue,
      expected: expectedLimits.defaultValue - expectedLimits.keyboardStep,
    },
    {
      key: "ArrowRight",
      current: expectedLimits.defaultValue,
      expected: expectedLimits.defaultValue + expectedLimits.keyboardStep,
    },
    {
      key: "Home",
      current: expectedLimits.defaultValue,
      expected: expectedLimits.min,
    },
    {
      key: "End",
      current: expectedLimits.defaultValue,
      expected: expectedLimits.max,
    },
    {
      key: "Enter",
      current: expectedLimits.min + 7,
      expected: expectedLimits.defaultValue,
    },
    {
      key: "ArrowLeft",
      current: expectedLimits.min + 1,
      expected: expectedLimits.min,
    },
    {
      key: "ArrowRight",
      current: expectedLimits.max - 1,
      expected: expectedLimits.max,
    },
  ])(
    "$key moves $current to $expected and requests immediate persistence",
    ({ key, current, expected }) => {
      expect(apply(state(current), { type: "key", key })).toEqual({
        state: state(expected),
        effect: { type: "persist", percent: expected },
      });
    },
  );

  it("preserves state and has no effect for unsupported keys", () => {
    const current = state(expectedLimits.defaultValue + 9);
    expect(apply(current, { type: "key", key: "Escape" })).toEqual({
      state: current,
    });
  });
});
