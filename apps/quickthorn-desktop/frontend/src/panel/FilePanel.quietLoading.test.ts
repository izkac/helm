import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import { panelWorkingIndicator, type PanelState } from "./panelState";

const panelSource = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

function ruleBody(selector: string): string {
  const start = styles.indexOf(`${selector} {`);
  expect(start, `${selector} exists`).toBeGreaterThanOrEqual(0);
  const open = styles.indexOf("{", start);
  const close = styles.indexOf("}", open);
  return styles.slice(open + 1, close);
}

describe("quiet in-panel listing state", () => {
  it("keeps the indicator visible for every unfinished phase and hides it for terminal phases", () => {
    const cases: Array<[PanelState, boolean]> = [
      [{ kind: "loading" }, true],
      [{ kind: "streaming" }, true],
      [{ kind: "slow" }, true],
      [{ kind: "stalled" }, true],
      [{ kind: "failed", message: "offline" }, false],
      [{ kind: "cancelled" }, false],
      [{ kind: "empty" }, false],
      [{ kind: "ready" }, false],
    ];

    for (const [state, expected] of cases) {
      expect(panelWorkingIndicator(state), state.kind).toBe(expected);
    }
  });

  it("renders the row scroller and loading overlay as siblings in a stable viewport", () => {
    const viewport = panelSource.indexOf('class="panel__listing-viewport"');
    const scroller = panelSource.indexOf('class="panel__scroller"');
    const overlay = panelSource.indexOf('class="panel__listing-state"', scroller);
    const rows = panelSource.indexOf("<Index each={positioned()}>", scroller);
    const rowsThroughOverlay = panelSource.slice(rows, overlay);

    expect(viewport).toBeGreaterThanOrEqual(0);
    expect(scroller).toBeGreaterThan(viewport);
    expect(rows).toBeGreaterThan(scroller);
    expect(overlay).toBeGreaterThan(rows);
    expect(rowsThroughOverlay).toMatch(
      /<\/Show>\s*<\/div>\s*<Show when=\{panelWorkingIndicator\(state\(\)\)\}>/,
    );
    expect(panelSource).toContain("paneListingStateTestId(props.side)");
    expect(panelSource).toContain("paneProgressTestId(props.side)");
    expect(panelSource).toContain('class="panel__listing-spinner"');
    expect(panelSource).not.toContain('class="progress-strip__track panel__progress"');
  });

  it("centres a bounded spinner without making the overlay intercept row input", () => {
    const viewport = ruleBody(".panel__listing-viewport");
    expect(viewport).toMatch(/position:\s*relative/);
    expect(viewport).toMatch(/flex:\s*1/);
    expect(viewport).toMatch(/min-height:\s*0/);

    const overlay = ruleBody(".panel__listing-state");
    expect(overlay).toMatch(/position:\s*absolute/);
    expect(overlay).toMatch(/inset:\s*0/);
    expect(overlay).toMatch(/place-items:\s*center/);
    expect(overlay).toMatch(/pointer-events:\s*none/);

    const scroller = ruleBody(".panel__scroller");
    expect(scroller).toMatch(/height:\s*100%/);
    expect(scroller).toMatch(/min-height:\s*0/);

    const spinner = ruleBody(".panel__listing-spinner");
    expect(spinner).toMatch(/width:\s*1rem/);
    expect(spinner).toMatch(/height:\s*1rem/);
    expect(spinner).toMatch(/border-radius:\s*50%/);
    expect(spinner).toMatch(/animation:/);
  });

  it("freezes the spinner in the existing reduced-motion media rule", () => {
    const reducedMotion = styles.slice(styles.indexOf("@media (prefers-reduced-motion: reduce)"));
    expect(reducedMotion).toMatch(/\.panel__listing-spinner\s*\{[^}]*animation:\s*none/s);
  });
});
