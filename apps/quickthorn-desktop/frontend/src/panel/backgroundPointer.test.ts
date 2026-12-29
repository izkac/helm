import { describe, expect, it } from "vitest";

import { createPaneBackgroundPointer, isPaneBackgroundTarget } from "./backgroundPointer";

/** A DOM-like node: `closest(".row")` answers only for nodes inside a row. */
function node(insideRow: boolean) {
  return { closest: (selector: string) => (selector === ".row" && insideRow ? {} : null) };
}
const row = node(true);
const blank = node(false);

function mouse(target: unknown, overrides: Partial<{ button: number; ctrlKey: boolean; shiftKey: boolean; altKey: boolean; metaKey: boolean }> = {}) {
  return { target, button: 0, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, ...overrides };
}

describe("pane background pointer target", () => {
  it("treats blank scroller space as background and anything inside a row as a row", () => {
    expect(isPaneBackgroundTarget(blank)).toBe(true);
    expect(isPaneBackgroundTarget(row)).toBe(false);
    expect(isPaneBackgroundTarget(null)).toBe(false);
    expect(isPaneBackgroundTarget({})).toBe(false);
  });
});

describe("pane background click gate", () => {
  it("accepts a plain left click that starts and ends on background", () => {
    const pointer = createPaneBackgroundPointer();
    pointer.mouseDown(mouse(blank));
    expect(pointer.click(mouse(blank))).toBe(true);
  });

  it("never treats a click that started on a row as background", () => {
    const pointer = createPaneBackgroundPointer();
    pointer.mouseDown(mouse(row));
    // The click lands on the shared ancestor when the pointer leaves the row.
    expect(pointer.click(mouse(blank))).toBe(false);
  });

  it("ignores clicks on rows, modified clicks and clicks without a background press", () => {
    const pointer = createPaneBackgroundPointer();
    pointer.mouseDown(mouse(row));
    expect(pointer.click(mouse(row))).toBe(false);
    for (const modifier of ["ctrlKey", "shiftKey", "altKey", "metaKey"] as const) {
      pointer.mouseDown(mouse(blank));
      expect(pointer.click(mouse(blank, { [modifier]: true }))).toBe(false);
    }
    expect(pointer.click(mouse(blank))).toBe(false);
  });

  it("does not let one background press arm a second click", () => {
    const pointer = createPaneBackgroundPointer();
    pointer.mouseDown(mouse(blank));
    expect(pointer.click(mouse(blank))).toBe(true);
    expect(pointer.click(mouse(blank))).toBe(false);
  });
});

describe("pane background right pointer", () => {
  it("opens the folder menu on a right press over background, not over rows", () => {
    const pointer = createPaneBackgroundPointer();
    expect(pointer.mouseDown(mouse(blank, { button: 2 }))).toBe("menu");
    expect(pointer.mouseDown(mouse(row, { button: 2 }))).toBeNull();
    expect(pointer.mouseDown(mouse(blank))).toBeNull();
  });

  it("uses native contextmenu only as a fallback when the press did not open it", () => {
    const pointer = createPaneBackgroundPointer();
    expect(pointer.mouseDown(mouse(blank, { button: 2 }))).toBe("menu");
    expect(pointer.contextMenu(mouse(blank, { button: 2 }))).toBe(false);
    // Keyboard/menu-key contextmenu with no press: open it once.
    expect(pointer.contextMenu(mouse(blank, { button: 2 }))).toBe(true);
    // Rows own their own context menu.
    expect(pointer.contextMenu(mouse(row, { button: 2 }))).toBe(false);
  });

  it("forgets the press on right release, like rows, so a later native menu opens", () => {
    const pointer = createPaneBackgroundPointer();
    expect(pointer.mouseDown(mouse(blank, { button: 2 }))).toBe("menu");
    pointer.mouseUp(mouse(blank, { button: 2 }));
    expect(pointer.contextMenu(mouse(blank, { button: 2 }))).toBe(true);
  });
});
