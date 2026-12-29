import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import { paneEscapeAction, type PaneEscapeState } from "./paneEscape";

const idle: PaneEscapeState = { filterBarOpen: false, filterText: "", jumpActive: false, selectedCount: 0 };

// UX-13: Escape in an active pane had no way to clear the selection, and an
// empty Quick Filter bar stayed open across Escape.
describe("Escape in a pane list", () => {
  it("closes an open empty filter bar first, leaving marks and the jump alone", () => {
    expect(paneEscapeAction({ ...idle, filterBarOpen: true, jumpActive: true, selectedCount: 3 })).toBe("closeFilterBar");
  });

  it("then clears an active Type-to-Jump prefix", () => {
    expect(paneEscapeAction({ ...idle, jumpActive: true, selectedCount: 3 })).toBe("clearJump");
    expect(paneEscapeAction({ ...idle, filterBarOpen: true, filterText: "a", jumpActive: true })).toBe("clearJump");
  });

  it("then clears a non-empty quick filter", () => {
    expect(paneEscapeAction({ ...idle, filterBarOpen: true, filterText: "*.txt", selectedCount: 3 })).toBe("clearFilter");
  });

  it("then clears a non-empty selection, and otherwise does nothing", () => {
    expect(paneEscapeAction({ ...idle, selectedCount: 2 })).toBe("clearSelection");
    expect(paneEscapeAction(idle)).toBeNull();
    expect(paneEscapeAction({ ...idle, selectedCount: null })).toBeNull();
  });
});

describe("Escape wiring", () => {
  const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
  const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

  it("the list routes Escape through the decision and clears marks through core", () => {
    expect(panel).toMatch(/function handleListKey[\s\S]*?paneEscapeAction\(\{[\s\S]*?props\.onEscapeClearSelection\?\.\(\)/);
    expect(main).toMatch(/async function clearSelectionFromEscape\(side: PaneSide\)[\s\S]*?await execute\("select\.clear"\);/);
    expect(main.match(/onEscapeClearSelection=\{\(side\) => void clearSelectionFromEscape\(side\)\}/g)).toHaveLength(2);
  });

  it("Escape in an empty filter or a cleared filter closes the bar, and so does a folder change", () => {
    expect(panel).toMatch(/async function handleFilterKey[\s\S]*?event\.key === "Escape" && visibleFilterText\(chrome\(\), draft\(\)\)\.length === 0[\s\S]*?setFilterOpen\(false\);\s*scroller\?\.focus\(\);/);
    expect(panel).toMatch(/action === "clearFilter"\) \{[\s\S]*?setFilterOpen\(false\);\s*void clearFilter\(event\);/);
    expect(panel).toMatch(/createEffect\(on\(\(\) => chrome\(\)\?\.path, \(\) => \{\s*if \(draft\(\)\.length === 0 && document\.activeElement !== filterInput\) setFilterOpen\(false\);/);
  });
});
