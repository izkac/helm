import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");

describe("FilePanel core selection-summary wiring", () => {
  it("queries Query::SelectionSummary for the pane tab and never totals mounted rows", () => {
    expect(panel).toContain("query({ SelectionSummary: { tab: props.tab } })");
    expect(panel).toContain("paneSelectionSummary(");
    expect(panel).toContain("listingTotal:");
    expect(panel).not.toContain("selectedRows:");
    expect(panel).not.toContain("positioned().filter((entry) => entry.row.selected)");
  });

  it("refreshes the summary on the existing listing/selection revision path, not a timer", () => {
    expect(panel).toContain("createFilePanelForcedRefreshEffect(() => props.revision");
    expect(panel).toMatch(/props\.revision\s*\?\?\s*0/);
    expect(panel).not.toMatch(/setInterval\([^)]*SelectionSummary/);
    expect(panel).not.toMatch(/FIND_POLL_MS/);
  });
});
