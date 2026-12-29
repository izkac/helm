import { describe, expect, it } from "vitest";

import { pointerBackgroundPlan } from "./pointerRoute";

describe("pane background click plan", () => {
  it("activates an inactive pane, then clears its marks through core", () => {
    const plan = pointerBackgroundPlan({ activePane: "left", targetPane: "right" });

    expect(plan.map((step) => step.id)).toEqual(["panel.switch", "select.clear"]);
    expect(plan[0]?.refresh).toBe("workspace");
    expect(plan[1]?.refresh).toBe("window");
  });

  it("only clears marks when the pane is already active", () => {
    expect(pointerBackgroundPlan({ activePane: "left", targetPane: "left" })).toEqual([
      { id: "select.clear", refresh: "window" },
    ]);
  });

  it("never moves the cursor: no cursor or row-index command is planned", () => {
    for (const plan of [
      pointerBackgroundPlan({ activePane: "left", targetPane: "right" }),
      pointerBackgroundPlan({ activePane: "right", targetPane: "right" }),
    ]) {
      expect(plan.some((step) => step.id.startsWith("cursor."))).toBe(false);
      expect(plan.some((step) => step.args != null && "index" in step.args)).toBe(false);
    }
  });
});
