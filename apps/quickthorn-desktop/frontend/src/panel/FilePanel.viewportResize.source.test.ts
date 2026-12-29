import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

/**
 * Task 2.3 (`pane-mouse-actions`): the resize correction runs from a real
 * observation of the row scroller, wired thinly in `FilePanel`. The behavior
 * itself is covered by value in `viewportResize.test.ts`; vitest cannot mount
 * the panel under `environment: "node"`, so the wiring is pinned by source.
 */
const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
const compact = (text: string) => text.replace(/\s+/g, "");
const source = compact(panel);

describe("FilePanel resize wiring", () => {
  it("observes the row scroller's own size and coalesces notifications per frame", () => {
    expect(source).toMatch(/constresizeObserver=newResizeObserver\(\(\)=>(?:\{[^}]*?)?viewportResize\.observe\(\)/);
    expect(source).toContain("resizeObserver.observe(scroller);");
    expect(source).toContain(compact("resizeObserver.disconnect();"));
    expect(source).toContain(compact("viewportResize.dispose();"));
    // A window-level listener would miss splitter drags and chrome growth.
    expect(panel).not.toContain('addEventListener("resize"');
  });

  it("corrects from the live viewport and displayed cursor, and refreshes the window unforced", () => {
    const factory = source.match(/createViewportResizeCorrection\(\{(.*?)\}\);/)?.[1] ?? "";
    expect(factory).toContain("measure:currentViewport,");
    expect(factory).toContain("cursorIndex:displayedCursorIndex,");
    expect(factory).toContain("total:listingTotal,");
    expect(factory).toContain("scroller.scrollTop=px");
    // Single-flight `fetchWindow` decides whether a request is needed; a forced
    // fetch per resize would defeat it.
    expect(factory).toContain("refreshWindow:()=>voidfetchWindow(),");
    expect(factory).not.toContain("fetchWindow(true)");
    expect(factory).toContain("requestFrame:(run)=>requestAnimationFrame(run),");
    expect(factory).toContain("cancelFrame:(handle)=>cancelAnimationFrame(handle),");
    // A resize never activates the pane or moves keyboard focus.
    expect(factory).not.toMatch(/focus|onBackground|onRowClick|panel\.switch/);
  });

  it("serves page commands from the same correction's live capacity", () => {
    expect(source).toContain(compact("onCleanup(registerPageRows(props.side, () => viewportResize.pageRows()));"));
    expect(source).not.toContain(compact("registerPageRows(props.side, () => pageRowCount(currentViewport()))"));
  });
});
