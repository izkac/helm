import { describe, expect, it } from "vitest";

import { executedPaneTab } from "./viewports";

describe("executed command pane routing", () => {
  it("selects the resolved pane tab for the post-execute refresh", () => {
    const workspace = {
      active_side: "left" as const,
      left: { active_tab: 11 },
      right: { active_tab: 29 },
    };

    expect(executedPaneTab(workspace, "right")).toBe(29);
    expect(executedPaneTab(workspace, undefined)).toBe(11);
  });
});
