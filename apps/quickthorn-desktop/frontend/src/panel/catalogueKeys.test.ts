import { describe, expect, it, vi } from "vitest";

import { catalogueKeyAction, focusCatalogue, moveCatalogueKeyCursor, registerCatalogueKeys, routeCatalogueKey } from "./catalogueKeys";

const key = (k: string, mods: Partial<{ ctrlKey: boolean; altKey: boolean; shiftKey: boolean }> = {}) =>
  ({ key: k, ctrlKey: false, altKey: false, shiftKey: false, ...mods });

/**
 * Review 2026-11-19, NW3: in a pane showing the Network list, arrows, Enter
 * and Backspace reached core and answered "this action requires a file
 * route"; the list never got the keys or the focus.
 */
describe("Network list keyboard ownership", () => {
  it("claims bare navigation keys and nothing else", () => {
    expect(["ArrowDown", "ArrowUp", "Home", "End", "Enter", "Backspace"].map((k) => catalogueKeyAction(key(k))))
      .toEqual(["down", "up", "first", "last", "activate", "back"]);
    for (const k of ["Tab", "F5", "a", "Delete", "Escape", " "]) expect(catalogueKeyAction(key(k))).toBeNull();
    expect(catalogueKeyAction(key("ArrowDown", { shiftKey: true }))).toBeNull();
    expect(catalogueKeyAction(key("Enter", { ctrlKey: true }))).toBeNull();
    expect(catalogueKeyAction(key("ArrowLeft", { altKey: true }))).toBeNull();
  });

  it("moves the cursor like a file pane, starting on the first row", () => {
    const ids = ["a", "b", "c"];
    expect(moveCatalogueKeyCursor(ids, null, "down")).toBe("a");
    expect(moveCatalogueKeyCursor(ids, null, "up")).toBe("a");
    expect(moveCatalogueKeyCursor(ids, "a", "down")).toBe("b");
    expect(moveCatalogueKeyCursor(ids, "c", "down")).toBe("c");
    expect(moveCatalogueKeyCursor(ids, "a", "up")).toBe("a");
    expect(moveCatalogueKeyCursor(ids, "b", "last")).toBe("c");
    expect(moveCatalogueKeyCursor(ids, "b", "first")).toBe("a");
    expect(moveCatalogueKeyCursor(ids, "gone", "down")).toBe("a");
    expect(moveCatalogueKeyCursor([], null, "down")).toBeNull();
  });

  it("routes a key to the list of the pane that shows one, and only that pane", () => {
    const run = vi.fn();
    const focus = vi.fn();
    const release = registerCatalogueKeys("left", { run, focus });

    expect(routeCatalogueKey("left", key("ArrowDown"))).toBe(true);
    expect(run).toHaveBeenCalledWith("down");
    expect(routeCatalogueKey("left", key("F5"))).toBe(false);
    expect(routeCatalogueKey("right", key("ArrowDown"))).toBe(false);
    expect(focusCatalogue("left")).toBe(true);
    expect(focus).toHaveBeenCalledTimes(1);
    expect(focusCatalogue("right")).toBe(false);

    release();
    expect(routeCatalogueKey("left", key("ArrowDown"))).toBe(false);
    expect(focusCatalogue("left")).toBe(false);
  });
});
