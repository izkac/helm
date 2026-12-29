import { describe, expect, it } from "vitest";

import type { CommandInfo } from "../generated/api";
import {
  SHORTCUT_COMPACT_TITLES,
  SHORTCUT_ROSTER_COMMAND_IDS,
  shortcutRosterButtons,
} from "./shortcutRoster";

function command(id: string, title: string, bindings: string[]): CommandInfo {
  return { id, title, bindings, category: "File", args_schema: {} };
}

/**
 * Group 1 red tests for "compact labels + live binding caps after rebind"
 * (workspace-shell-redesign tasks.md 1.2, item 2).
 *
 * Registry titles below are deliberately different strings from the typed
 * compact map (e.g. "Open in Viewer" vs "View") so a projector that
 * conflates the two sources — or hardcodes a label instead of reading the
 * map/registry — fails this test, not just a stub that returns nothing.
 */
const REGISTRY: CommandInfo[] = [
  command("view.open", "Open in Viewer", ["F3"]),
  command("file.edit", "Open in Editor", ["F4"]),
  command("file.copy", "Duplicate selection", ["F5"]),
  command("file.move", "Relocate selection", ["F6"]),
  command("file.mkdir", "Create a directory", ["F7"]),
  command("file.trash", "Send to Trash", ["F8"]),
  command("shell.open_terminal", "Open a shell here", ["F9"]),
  command("find.start", "Search files", ["Alt+F7"]),
  command("palette.open", "Open the command palette", ["Ctrl+P"]),
];

describe("shortcutRosterButtons projector", () => {
  it("projects compact titles from the typed map, full titles and caps from the live registry, over the eight-id roster with find.start dropped", () => {
    expect(SHORTCUT_ROSTER_COMMAND_IDS).not.toContain("find.start");
    expect(SHORTCUT_ROSTER_COMMAND_IDS.length).toBe(8);

    const buttons = shortcutRosterButtons(REGISTRY);
    expect(buttons.map((b) => b.id)).toEqual([...SHORTCUT_ROSTER_COMMAND_IDS]);
    expect(buttons.some((b) => b.id === "find.start")).toBe(false);

    const copy = buttons.find((b) => b.id === "file.copy");
    expect(copy?.compactTitle).toBe(SHORTCUT_COMPACT_TITLES["file.copy"]);
    expect(copy?.compactTitle).toBe("Copy");
    // The full title comes from the registry, not the compact map — the two
    // must stay distinct sources.
    expect(copy?.fullTitle).toBe("Duplicate selection");
    expect(copy?.fullTitle).not.toBe(copy?.compactTitle);
    expect(copy?.keyCap).toBe("F5");
  });

  it("moves the key-cap after a rebind, with the compact title unchanged (no code change)", () => {
    const rebound = REGISTRY.map((c) =>
      c.id === "file.copy" ? command(c.id, c.title, ["Ctrl+C"]) : c,
    );
    const before = shortcutRosterButtons(REGISTRY).find((b) => b.id === "file.copy");
    const after = shortcutRosterButtons(rebound).find((b) => b.id === "file.copy");

    expect(before?.keyCap).toBe("F5");
    expect(after?.keyCap).toBe("Ctrl+C");
    expect(after?.compactTitle).toBe(before?.compactTitle);
  });

  it("renders an unbound command with an empty cap", () => {
    const unbound = REGISTRY.map((c) =>
      c.id === "shell.open_terminal" ? command(c.id, c.title, []) : c,
    );
    const button = shortcutRosterButtons(unbound).find((b) => b.id === "shell.open_terminal");
    expect(button?.keyCap).toBe("");
  });

  it("uses a multi-binding non-trash command's first binding, not an arbitrary one", () => {
    // Without a bare function key the cap is the first binding — pin it by
    // reading the fixture's own bindings back, never a literal.
    const multiBound = REGISTRY.map((c) =>
      c.id === "file.copy" ? command(c.id, c.title, ["Ctrl+C", "Ctrl+Insert"]) : c,
    );
    const fixtureBindings = multiBound.find((c) => c.id === "file.copy")!.bindings;
    const button = shortcutRosterButtons(multiBound).find((b) => b.id === "file.copy");
    expect(button?.keyCap).toBe(fixtureBindings[0]);
  });

  it("falls back to the roster id for a command absent from the registry, with an empty cap", () => {
    // fnBar.ts's existing projector falls back to the id when a roster
    // command has no registry entry (fnBar.ts:92); the new projector must
    // not silently drop the button or crash instead.
    const withoutPalette = REGISTRY.filter((c) => c.id !== "palette.open");
    const button = shortcutRosterButtons(withoutPalette).find((b) => b.id === "palette.open");
    expect(button).toBeDefined();
    expect(button?.fullTitle).toBe("palette.open");
    expect(button?.keyCap).toBe("");
    // The compact title still comes from the typed map regardless of
    // whether the registry knows the command — it is not sourced from the
    // (absent) registry entry.
    expect(button?.compactTitle).toBe(SHORTCUT_COMPACT_TITLES["palette.open"]);
  });
});

/**
 * UX-20: the bar's cap prefers a bare function key over the lexicographically
 * first binding, so trash reads "F8 Delete" (Total Commander), not
 * "Delete Delete".
 */
describe("shortcutRosterButtons — function key wins the cap", () => {
  it("shows F8 for trash bound to Delete and F8 (sorted: Delete first)", () => {
    const registry = REGISTRY.map((c) =>
      c.id === "file.trash" ? command(c.id, c.title, ["Delete", "F8"]) : c,
    );
    const button = shortcutRosterButtons(registry).find((b) => b.id === "file.trash");
    expect(button?.keyCap).toBe("F8");
    expect(button?.compactTitle).toBe("Delete");
  });

  it("shows Delete when trash is bound only to Delete", () => {
    const registry = REGISTRY.map((c) =>
      c.id === "file.trash" ? command(c.id, c.title, ["Delete"]) : c,
    );
    expect(shortcutRosterButtons(registry).find((b) => b.id === "file.trash")?.keyCap).toBe("Delete");
  });

  it("prefers the function key for any roster command, not only trash", () => {
    const registry = REGISTRY.map((c) =>
      c.id === "file.copy" ? command(c.id, c.title, ["Ctrl+C", "F5"]) : c,
    );
    expect(shortcutRosterButtons(registry).find((b) => b.id === "file.copy")?.keyCap).toBe("F5");
  });

  it("shows an empty cap when file.trash is unbound", () => {
    const registry = REGISTRY.map((c) => (c.id === "file.trash" ? command(c.id, c.title, []) : c));
    expect(shortcutRosterButtons(registry).find((b) => b.id === "file.trash")?.keyCap).toBe("");
  });
});
