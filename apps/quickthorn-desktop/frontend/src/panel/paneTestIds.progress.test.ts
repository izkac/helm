import { describe, expect, it } from "vitest";

import { paneProgressTestId, paneTestId } from "./paneTestIds";
import type { PaneSide } from "../generated/api";

describe("pane working-indicator test id", () => {
  it("names each pane's working indicator distinctly from the pane shell", () => {
    const sides: PaneSide[] = ["left", "right"];
    for (const side of sides) {
      const progress = paneProgressTestId(side);
      expect(progress).toBe(`pane-${side}-progress`);
      expect(progress).not.toBe(paneTestId(side));
    }
  });
});
