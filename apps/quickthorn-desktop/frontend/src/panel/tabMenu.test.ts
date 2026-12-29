import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import type { CommandInfo } from "../generated/api";
import type { ContextMenuCommand } from "../context-menu/contextMenuModel";
import { tabContextMenuEntries } from "./tabMenu";

function command(id: string, title: string, bindings: string[]): CommandInfo {
  return { id, title, bindings, category: "Tabs", args_schema: {} } as CommandInfo;
}

const REGISTRY = [
  command("tab.new", "New Tab", ["Ctrl+T"]),
  command("tab.close", "Close Tab", ["Ctrl+W"]),
  command("tab.close_others", "Close Other Tabs", ["Ctrl+Shift+W"]),
  command("tab.reopen_closed", "Reopen Closed Tab", ["Ctrl+Shift+T"]),
  command("tab.lock_toggle", "Lock/Unlock Tab", []),
];

const commands = (entries: ReturnType<typeof tabContextMenuEntries>) =>
  entries.filter((entry): entry is ContextMenuCommand => entry.kind === "command");

describe("tab context menu (UX-31)", () => {
  it("offers lock, duplicate, close, close others and reopen, addressed at the tab", () => {
    const entries = commands(tabContextMenuEntries({ tab: 7, locked: false }, { tabCount: 3, active: true }, REGISTRY));
    expect(entries.map((entry) => entry.title)).toEqual([
      "Lock Tab",
      "Duplicate Tab",
      "Close Tab",
      "Close Other Tabs",
      "Reopen Closed Tab",
    ]);
    expect(entries.every((entry) => entry.args?.tab === 7)).toBe(true);
    expect(entries.find((entry) => entry.id === "tab.reopen_closed")?.shortcut).toBe("Ctrl+Shift+T");
    expect(entries.some((entry) => entry.disabledReason)).toBe(false);
  });

  it("names Unlock and refuses Close for a locked tab", () => {
    const entries = commands(tabContextMenuEntries({ tab: 7, locked: true }, { tabCount: 3, active: true }, REGISTRY));
    expect(entries[0]?.title).toBe("Unlock Tab");
    expect(entries.find((entry) => entry.id === "tab.close")?.disabledReason).toMatch(/locked/i);
    expect(entries.find((entry) => entry.id === "tab.close_others")?.disabledReason).toBeUndefined();
  });

  it("keeps the last tab open and shows active-tab chords only on the active tab", () => {
    const only = commands(tabContextMenuEntries({ tab: 1, locked: false }, { tabCount: 1, active: false }, REGISTRY));
    expect(only.find((entry) => entry.id === "tab.close")?.disabledReason).toBeTruthy();
    expect(only.find((entry) => entry.id === "tab.close_others")?.disabledReason).toBeTruthy();
    expect(only.find((entry) => entry.id === "tab.new")?.shortcut).toBe("");
    expect(only.find((entry) => entry.id === "tab.close")?.shortcut).toBe("");
  });
});

describe("tab strip wiring (UX-31)", () => {
  const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

  it("opens the menu on right-click and routes each entry through core", () => {
    expect(main).toMatch(/onContextMenu=\{\(event\) => \{\s*event\.preventDefault\(\);\s*event\.stopPropagation\(\);\s*props\.onTabContextMenu\(tab,/);
    expect(main).toContain("onTabContextMenu={openTabContextMenu}");
    for (const id of ["tab.lock_toggle", "tab.close_others", "tab.reopen_closed"]) {
      expect(main).toContain(`await execute("${id}"`);
    }
  });

  it("shows a lock and no close button on a locked tab", () => {
    expect(main).toContain("<path d={phosphorPaths.lock} />");
    expect(main).toContain("<Show when={props.pane.tabs.length > 1 && !tab.locked}>");
  });
});
