import { describe, expect, it } from "vitest";

import { pointerCheckboxPlan, type PointerIntent } from "./pointerRoute";

const clickedIndex = 17;
const activePane = "left" as const;

function intent(overrides: Partial<PointerIntent> = {}): PointerIntent {
  return {
    activePane,
    targetPane: activePane,
    index: clickedIndex,
    ctrl: false,
    shift: false,
    ...overrides,
  };
}

describe("pointer checkbox routing", () => {
  it.each([
    { ctrl: false, shift: false },
    { ctrl: true, shift: false },
    { ctrl: false, shift: true },
    { ctrl: true, shift: true },
  ])("toggles only that index for ctrl=$ctrl shift=$shift", (modifiers) => {
    expect(pointerCheckboxPlan(intent(modifiers))).toEqual([
      {
        id: "select.toggle_at",
        args: { index: clickedIndex },
        refresh: "window",
      },
    ]);
  });

  it("activates an inactive pane before toggling that pane's row", () => {
    const inactive = pointerCheckboxPlan(
      intent({ targetPane: "right", ctrl: true, shift: true }),
    );
    expect(inactive).toEqual([
      { id: "panel.switch", refresh: "workspace" },
      {
        id: "select.toggle_at",
        args: { index: clickedIndex },
        refresh: "window",
      },
    ]);
    expect(inactive.some((step) => step.id === "select.range_to")).toBe(false);
    expect(inactive.some((step) => step.id === "cursor.to")).toBe(false);
  });
});
