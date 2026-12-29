import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const source = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

describe("FilePanel centred cancel and recovery state", () => {
  it("keeps stalled Cancel inside the in-panel loading overlay", () => {
    const scroller = source.indexOf('class="panel__scroller"');
    const overlay = source.indexOf('class="panel__listing-state"', scroller);
    const cancel = source.indexOf("paneCancelTestId(props.side)");

    expect(scroller).toBeGreaterThanOrEqual(0);
    expect(overlay).toBeGreaterThan(scroller);
    expect(cancel).toBeGreaterThan(overlay);
    expect(source.slice(0, scroller)).not.toContain("paneCancelTestId(props.side)");
  });

  it("renders Loading stopped with compact Retry and Back actions only for Cancelled", () => {
    const cancelled = source.indexOf('when={state().kind === "cancelled"}');
    expect(cancelled).toBeGreaterThanOrEqual(0);
    expect(source.indexOf("Loading stopped", cancelled)).toBeGreaterThan(cancelled);
    expect(source.indexOf("paneRetryTestId(props.side)", cancelled)).toBeGreaterThan(cancelled);
    expect(source.indexOf("paneBackTestId(props.side)", cancelled)).toBeGreaterThan(cancelled);
    expect(source.indexOf("void historyBackCurrentPane()", cancelled)).toBeGreaterThan(cancelled);
    expect(source).toContain('when={state().kind === "failed"}');
  });

  it("lets only the compact controls opt back into pointer input", () => {
    expect(styles).toMatch(/\.panel__listing-state\s*\{[^}]*pointer-events:\s*none/s);
    expect(styles).toMatch(/\.panel__listing-actions[^{]*\{[^}]*pointer-events:\s*none/s);
    expect(styles).toMatch(/\.panel__listing-actions[^}]*button[^{]*\{[^}]*pointer-events:\s*auto/s);
  });
});
