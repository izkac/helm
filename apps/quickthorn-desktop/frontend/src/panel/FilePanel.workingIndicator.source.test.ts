import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const source = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");

describe("FilePanel working indicator wiring", () => {
  it("shows the small spinner only when panelWorkingIndicator(state()) is true", () => {
    expect(source).toContain("panelWorkingIndicator(state())");
    expect(source).toContain('class="panel__listing-spinner"');
    expect(source).not.toContain('class="progress-strip__track panel__progress"');
    // Not a new animation vocabulary: no bespoke keyframes/animation class
    // introduced by this component.
    expect(source).not.toMatch(/animation:\s*panel-progress/);
  });

  it("names the indicator with the pane test-id convention", () => {
    expect(source).toContain("paneProgressTestId(props.side)");
  });

  it("places the indicator beside the always-mounted row scroller", () => {
    const viewport = source.indexOf('class="panel__listing-viewport"');
    const scroller = source.indexOf('class="panel__scroller"');
    const overlay = source.indexOf("paneListingStateTestId(props.side)", scroller);
    const progress = source.indexOf("paneProgressTestId(props.side)");
    const rows = source.indexOf("<Index each={positioned()}>", scroller);
    const rowsThroughOverlay = source.slice(rows, overlay);
    expect(viewport).toBeGreaterThanOrEqual(0);
    expect(scroller).toBeGreaterThan(viewport);
    expect(rows).toBeGreaterThan(scroller);
    expect(overlay).toBeGreaterThan(rows);
    expect(rowsThroughOverlay).toMatch(
      /<\/Show>\s*<\/div>\s*<Show when=\{panelWorkingIndicator\(state\(\)\)\}>/,
    );
    expect(overlay).toBeGreaterThan(scroller);
    expect(progress).toBeGreaterThan(overlay);
  });
});
