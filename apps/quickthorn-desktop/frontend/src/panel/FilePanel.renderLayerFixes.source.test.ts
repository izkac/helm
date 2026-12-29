import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const source = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");

describe("FilePanel render-layer fixes (group-6 review defects #2 and #3)", () => {
  it("marks the row list busy while Stalled — a visible role=\"progressbar\" must not tell assistive tech the pane is idle", () => {
    expect(source).toContain('["loading", "streaming", "slow", "stalled"].includes(state().kind)');
  });

  it("gives Stalled the same urgent status treatment as Slow, not the muted default — it is the state that asks the user to act", () => {
    expect(source).toContain('"panel__status--slow": state().kind === "slow" || state().kind === "stalled"');
  });
});
