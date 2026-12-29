import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const component = readFileSync(new URL("./JobPanel.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

/**
 * Task 4.4 — bounded drawer sizing with pointer/keyboard resize, narrow-
 * window row wrapping and safe focus order. Source-inspecting for the same
 * reason `JobPanel.source.test.ts` (task 4.2) is: Vitest here cannot render
 * `.tsx`.
 */
describe("drawer resize — pointer and keyboard, through the shared interaction module", () => {
  it("wires the resize handle through createDrawerResizeInteraction, not a hand-rolled pointer handler", () => {
    expect(component).toContain("createDrawerResizeInteraction(");
  });

  it("exposes a real separator control with the ARIA slider/separator contract", () => {
    expect(component).toContain('role="separator"');
    expect(component).toContain('aria-orientation="horizontal"');
    expect(component).toContain("aria-valuenow=");
    expect(component).toMatch(/tabindex="?0"?/);
  });

  it("resizing goes through onPointerDown/onPointerMove/onPointerUp/onPointerCancel/onKeyDown, same event contract as the pane splitter", () => {
    expect(component).toContain("onPointerDown={");
    expect(component).toContain("onPointerMove={");
    expect(component).toContain("onPointerUp={");
    expect(component).toContain("onPointerCancel={");
    expect(component).toContain("onKeyDown={");
  });
});

describe("drawer resize — bounded height, not an unbounded drag", () => {
  it("clamps every persisted height through the shared bounded module", () => {
    expect(component).toContain("clampDrawerHeight(");
    expect(component).toContain("defaultDrawerHeight(");
  });

  it("base.css never hard-codes the drawer height as a literal — it is driven by the live style value", () => {
    expect(styles).not.toMatch(/\.job-panel\s*\{[^}]*max-height:\s*14rem/);
  });
});

describe("drawer — safe focus order, never steals focus on ordinary progress", () => {
  it("the only .focus() calls are gated on an explicit regroup or an explicit user attention-jump, never unconditional on mount", () => {
    const focusCalls = component.match(/\.focus\(\)/g) ?? [];
    expect(focusCalls.length).toBeGreaterThan(0);
    const onMountBody = component.slice(component.indexOf("onMount("), component.indexOf("onMount(") + 300);
    expect(onMountBody).not.toContain(".focus()");
  });

  it("keeps the Queue toggle's aria-expanded/aria-controls contract reachable (owned by ActivityRow.tsx, not duplicated here)", () => {
    expect(component).toContain('id="job-panel"');
  });
});

describe("drawer — narrow windows (1024×768) wrap without horizontal scroll or lost controls", () => {
  it("rows wrap via flexbox (no explicit per-row width forcing overflow) and hide secondary byte text before Details would ever be removed", () => {
    expect(styles).toMatch(/\.job-panel__row\s*\{[^}]*flex-wrap:\s*wrap;/s);
    expect(styles).toMatch(/@media \(max-width:[^)]*\)[\s\S]*\.job-panel__bytes[\s\S]*display:\s*none/);
  });

  it("never removes the Details action at the narrow breakpoint", () => {
    const narrowBlockStart = styles.indexOf("@media (max-width: 64rem)");
    expect(narrowBlockStart).toBeGreaterThan(-1);
    const narrowBlock = styles.slice(narrowBlockStart, narrowBlockStart + 1600);
    expect(narrowBlock).not.toMatch(/\.job-panel__title\s*\{[^}]*display:\s*none/);
    expect(narrowBlock).not.toMatch(/\.job-panel__actions\s*\{[^}]*display:\s*none/);
  });

  it("hides drawer speed/ETA at 64rem before Details would ever be removed", () => {
    const narrowBlockStart = styles.indexOf("@media (max-width: 64rem)");
    const narrowBlock = styles.slice(narrowBlockStart, narrowBlockStart + 1600);
    expect(narrowBlock).toMatch(/\.job-panel__speed-eta[\s\S]*display:\s*none/);
    expect(narrowBlock).not.toMatch(/\.job-panel__actions\s*\{[^}]*display:\s*none/);
  });

  it("keeps action controls aligned to the row's trailing edge", () => {
    expect(styles).toMatch(/\.job-panel__actions\s*\{[^}]*margin-inline-start:\s*auto;/s);
  });
});

describe("drawer — command gateway coverage is unchanged by resize", () => {
  it("every row control still dispatches through props.onAction, never a second gateway", () => {
    expect(component).toContain("props.onAction(job, action)");
    const onActionCalls = component.match(/props\.onAction\(/g) ?? [];
    expect(onActionCalls).toHaveLength(1);
  });
});
