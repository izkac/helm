import { describe, expect, it } from "vitest";

import { panelWorkingIndicator, type PanelState } from "./panelState";

/** Every sibling kind in one table so a helper that returned `true` too
 * broadly (or missed `stalled`) fails on a specific, named case rather than
 * only on the two positive ones. */
const cases: Array<[PanelState, boolean]> = [
  [{ kind: "failed", message: "disk read error" }, false],
  [{ kind: "loading" }, true],
  [{ kind: "streaming" }, true],
  [{ kind: "slow" }, true],
  [{ kind: "stalled" }, true],
  [{ kind: "cancelled" }, false],
  [{ kind: "empty" }, false],
  [{ kind: "ready" }, false],
];

describe("panelWorkingIndicator — the pane's quiet indicator remains until listing is terminal", () => {
  for (const [state, expected] of cases) {
    it(`is ${expected} for '${state.kind}'`, () => {
      expect(panelWorkingIndicator(state)).toBe(expected);
    });
  }
});
