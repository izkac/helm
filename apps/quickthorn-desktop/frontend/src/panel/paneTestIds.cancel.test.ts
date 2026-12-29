import { describe, expect, it } from "vitest";

import { paneCancelTestId, paneTestId } from "./paneTestIds";
import type { PaneSide } from "../generated/api";

describe("pane cancel-listing control test id", () => {
  it("names each pane's cancel control distinctly from the pane shell", () => {
    const sides: PaneSide[] = ["left", "right"];
    for (const side of sides) {
      const cancel = paneCancelTestId(side);
      expect(cancel).toBe(`pane-${side}-cancel`);
      expect(cancel).not.toBe(paneTestId(side));
    }
  });
});
