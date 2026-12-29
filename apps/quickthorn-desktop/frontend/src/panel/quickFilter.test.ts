import { describe, expect, it } from "vitest";
import {
  createStatusController,
  filterMatchStatus,
  shouldForwardQuickFilterKey,
  shouldKeepQuickFilterFocus,
  type QuickFilterKeyLike,
} from "./quickFilter";
import type { WindowResult } from "../generated/api";

const windowResult = (total: number): WindowResult => ({ complete: true, cursor_index: 0, enumeration_phase: "Complete", generation: 1, listing_error: null, total, rows: [] });

const key = (k: string, mods: Partial<QuickFilterKeyLike> = {}): QuickFilterKeyLike => ({
  key: k,
  ctrlKey: false,
  altKey: false,
  shiftKey: false,
  metaKey: false,
  ...mods,
});

describe("quick-filter key forwarding", () => {
  it("forwards navigation, activation, selection, function keys, and workspace shortcuts", () => {
    for (const ev of [
      key("Enter"),
      key("Enter", { altKey: true }),
      key("ArrowDown"),
      key("ArrowUp"),
      key("ArrowDown", { shiftKey: true }),
      key("PageDown"),
      key("PageUp"),
      key("Insert"),
      key("Tab"),
      key("ContextMenu"),
      key("F2"),
      key("F3"),
      key("F4"),
      key("F5"),
      key("F6"),
      key("F7"),
      key("F8"),
      key("F9"),
      key("F10", { shiftKey: true }),
      key("F10", { ctrlKey: true, shiftKey: true }),
      key("F5", { altKey: true }),
      key("Delete", { shiftKey: true }),
      key("ArrowLeft", { altKey: true }),
      key("ArrowRight", { altKey: true }),
      key("q", { ctrlKey: true }),
      key("p", { ctrlKey: true }),
      key("d", { ctrlKey: true }),
      key("h", { ctrlKey: true }),
    ]) {
      expect(shouldForwardQuickFilterKey(ev), `${ev.key} should forward`).toBe(true);
    }
  });

  it("keeps text editing, AltGr typing, caret moves, clipboard editing, and Escape inside the filter input", () => {
    for (const ev of [
      key("a"),
      key("I", { shiftKey: true }),
      key("*"),
      key(" "),
      key("@", { ctrlKey: true, altKey: true }),
      key("č", { getModifierState: (m) => m === "AltGraph" }),
      key("Backspace"),
      key("Backspace", { ctrlKey: true }),
      key("Delete"),
      key("ArrowLeft"),
      key("ArrowRight"),
      key("Home"),
      key("End"),
      key("ArrowLeft", { shiftKey: true }),
      key("a", { ctrlKey: true }),
      key("c", { ctrlKey: true }),
      key("v", { ctrlKey: true }),
      key("x", { ctrlKey: true }),
      key("z", { ctrlKey: true }),
      key("Escape"),
      key("Shift"),
      key("AltGraph"),
      key("a", { isComposing: true }),
    ]) {
      expect(shouldForwardQuickFilterKey(ev), `${ev.key} should stay in input`).toBe(false);
    }
  });

  it("keeps focus in Quick Filter for vertical row navigation and Insert, but hands focus to the list for actions", () => {
    for (const ev of [
      key("ArrowDown"),
      key("ArrowUp"),
      key("ArrowDown", { shiftKey: true }),
      key("ArrowUp", { shiftKey: true }),
      key("PageDown"),
      key("PageUp"),
      key("Insert"),
    ]) {
      expect(shouldKeepQuickFilterFocus(ev), `${ev.key} should keep filter focus`).toBe(true);
    }
    for (const ev of [
      key("Enter"),
      key("Tab"),
      key("F3"),
      key("F5"),
      key("F8"),
      key("ContextMenu"),
      key("Delete", { shiftKey: true }),
      key("ArrowDown", { altKey: true }),
      key("ArrowDown", { ctrlKey: true }),
    ]) {
      expect(shouldKeepQuickFilterFocus(ev), `${ev.key} should move focus to list`).toBe(false);
    }
  });
});

describe("quick-filter status projection", () => {
  it("uses the exact current WindowResult total only for a committed active filter", () => {
    const current = windowResult(7);
    expect(filterMatchStatus(null, current)).toBe("");
    expect(filterMatchStatus("", current)).toBe("");
    expect(filterMatchStatus("needle", current)).toBe("7 matches");
    expect(filterMatchStatus("needle", windowResult(0))).toBe("0 matches");
  });

  it("suppresses duplicate writes and performs work only for changed messages", () => {
    const writes: string[] = [];
    const status = createStatusController((message) => writes.push(message));
    expect(status.publish("")).toBe(false);
    expect(status.publish("")).toBe(false);
    expect(status.publish("7 matches")).toBe(true);
    expect(status.publish("7 matches")).toBe(false);
    expect(status.publish("8 matches")).toBe(true);
    expect(status.workCount()).toBe(2);
    expect(writes).toEqual(["7 matches", "8 matches"]);
  });
});
