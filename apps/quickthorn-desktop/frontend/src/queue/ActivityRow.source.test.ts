import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const component = readFileSync(new URL("./ActivityRow.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");
const shell = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

describe("global activity row structure", () => {
  it("keeps queue and undo as sibling buttons in one workspace-wide row", () => {
    expect(component).toContain('class="activity-row"');
    expect(component).toContain('class="activity-row__progress"');
    expect(component).toContain('class="activity-row__undo-button"');
    expect(component).not.toMatch(/<button[^>]*activity-row__progress[\s\S]*<button[^>]*activity-row__undo-button[\s\S]*<\/button>[\s\S]*<\/button>/);
  });

  it("places the row outside both panes and directly above the function-key bar", () => {
    const panes = shell.indexOf('class="panes"');
    const jobPanel = shell.indexOf("<JobPanel", panes);
    const activityRow = shell.indexOf("<ActivityRow", jobPanel);
    const functionKeys = shell.indexOf("<FunctionKeyBar", activityRow);
    expect(panes).toBeGreaterThan(-1);
    expect(jobPanel).toBeGreaterThan(panes);
    expect(activityRow).toBeGreaterThan(jobPanel);
    expect(functionKeys).toBeGreaterThan(activityRow);
    expect(shell.slice(activityRow, functionKeys)).toContain("undo={queue.undo()}");
  });

  it("preserves the job-panel toggle contract", () => {
    expect(component).toContain("aria-expanded={props.panelOpen}");
    expect(component).toContain('aria-controls="job-panel"');
    expect(component).toContain("props.onTogglePanel()");
  });

  it("keeps every unavailable state focusable and explained on hover and focus", () => {
    expect(component).not.toContain(" disabled=");
    expect(component).toContain("aria-disabled={!undo().enabled}");
    expect(component).toContain("aria-label={undo().explanation}");
    expect(component).toContain('aria-describedby="global-undo-explanation"');
    expect(component).toContain('role="tooltip"');
    expect(styles).toMatch(/\.activity-row__undo-control:hover\s+\.activity-row__undo-tooltip/);
    expect(styles).toMatch(/\.activity-row__undo-control:focus-within\s+\.activity-row__undo-tooltip/);
  });

  it("uses the vendored regular Phosphor glyph and existing color tokens", () => {
    expect(component).toContain("phosphorPaths.arrowCounterClockwise");
    expect(styles).toMatch(/\.activity-row__undo-button\s*\{[^}]*color:\s*var\(--text-secondary\)/s);
    expect(styles).not.toMatch(/\.activity-row[^}]*#[0-9a-f]{3,8}/i);
  });

  it("keeps progress shrinkable while the right-edge control stays fixed", () => {
    expect(styles).toMatch(/\.activity-row__progress\s*\{[^}]*flex:\s*1 1 auto;[^}]*min-width:\s*0;/s);
    expect(styles).toMatch(/\.activity-row__undo-control\s*\{[^}]*flex:\s*0 0 auto;/s);
    expect(styles).toMatch(/@media \(max-width:\s*30rem\)[\s\S]*\.activity-row__track/);
  });
});
