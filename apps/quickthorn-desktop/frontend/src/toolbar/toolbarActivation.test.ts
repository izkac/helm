import { describe, expect, it } from "vitest";

import type { PaneSide } from "../generated/api";
import { createToolbarActivation } from "./toolbarActivation";

/**
 * Group 1 red tests for "toolbar active-pane routing"
 * (workspace-shell-redesign tasks.md 1.2, item 1).
 *
 * Written as group-1 RED tests, when `createToolbarActivation` was a throwing
 * stub — they failed for that reason. Group 2 replaced the throw with real
 * code and they pass now. They still discriminate: each would fail against a
 * no-op implementation (one that never calls `dispatch`, or one that reads the
 * active pane once at creation instead of per-activation).
 */
describe("toolbar active-pane routing", () => {
  it("resolves the active pane at activation time, not when the handler was created", async () => {
    let side: PaneSide = "left";
    const dispatched: Array<{ pane: PaneSide; id: string }> = [];

    const activate = createToolbarActivation<void>({
      resolveActiveSide: () => side,
      dispatch: async (pane, id) => {
        dispatched.push({ pane, id });
      },
    });

    // The pane flips *after* the handler was built (the render that created
    // this button is long done) but *before* the click happens.
    side = "right";
    await activate("file.mkdir");

    // A captured-render-time bug would still report "left" here.
    expect(dispatched).toEqual([{ pane: "right", id: "file.mkdir" }]);

    // A second activation after another flip must track the new value too —
    // proving the resolver is read every time, not cached after first use.
    side = "left";
    await activate("file.mkdir");
    expect(dispatched).toEqual([
      { pane: "right", id: "file.mkdir" },
      { pane: "left", id: "file.mkdir" },
    ]);
  });

  it("dispatches exactly once per activation through the caller's gateway call", async () => {
    let calls = 0;
    const activate = createToolbarActivation<string>({
      resolveActiveSide: () => "right",
      dispatch: async (pane, id) => {
        calls += 1;
        return `${pane}:${id}`;
      },
    });

    const result = await activate("panel.drive_menu");

    expect(result).toBe("right:panel.drive_menu");
    expect(calls).toBe(1);
  });
});
