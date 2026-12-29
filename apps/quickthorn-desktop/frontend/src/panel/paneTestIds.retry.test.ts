import { describe, expect, it } from "vitest";

import { paneRetryTestId, paneTestId } from "./paneTestIds";
import type { PaneSide } from "../generated/api";

describe("pane retry control test id", () => {
  it("names each pane's retry control distinctly from the pane shell", () => {
    const sides: PaneSide[] = ["left", "right"];
    for (const side of sides) {
      const retry = paneRetryTestId(side);
      expect(retry).toBe(`pane-${side}-retry`);
      expect(retry).not.toBe(paneTestId(side));
    }
  });
});
