import { describe, expect, it } from "vitest";

import { rosterKeyCap } from "./shortcutRoster";

/**
 * UX-20: the shortcut bar paints a function key when the command has one.
 * `CommandInfo.bindings` arrives sorted lexicographically, so the default
 * `file.trash` bindings are `["Delete", "F8"]` and the bar read "Delete Delete".
 */
describe("rosterKeyCap — function key first", () => {
  it("shows F8 for trash under the default keymap's sorted bindings", () => {
    expect(rosterKeyCap(["Delete", "F8"])).toBe("F8");
  });

  it("does not take a modified function key or F13+ as the bare key", () => {
    expect(rosterKeyCap(["Alt+F7", "Shift+F8"])).toBe("Alt+F7");
    expect(rosterKeyCap(["Ctrl+X", "F13"])).toBe("Ctrl+X");
    expect(rosterKeyCap(["Ctrl+X", "F12"])).toBe("F12");
  });

  it("falls back to the first live binding when no function key is bound", () => {
    expect(rosterKeyCap(["Ctrl+P", "Ctrl+Shift+P"])).toBe("Ctrl+P");
  });

  it("is empty when the command is unbound", () => {
    expect(rosterKeyCap([])).toBe("");
  });
});
