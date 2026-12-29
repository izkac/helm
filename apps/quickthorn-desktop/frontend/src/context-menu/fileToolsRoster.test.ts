import { describe, expect, it } from "vitest";

import type { CommandInfo } from "../generated/api";
import { CONTEXT_MENU_ROSTER, projectContextMenu } from "./contextMenuModel";

function command(id: string, title: string, bindings: string[] = []): CommandInfo {
  return { id, title, bindings, category: "File", args_schema: {} };
}

/** Live registry rows, with the titles/bindings core actually reports. */
const LIVE_REGISTRY: CommandInfo[] = [
  command("file.activate", "Open, Enter or Launch", ["Enter"]),
  command("view.open", "View", ["F3"]),
  command("file.edit", "Edit", ["F4"]),
  command("file.open_with", "Open With", []),
  command("file.clipboard_copy", "Copy Files to Clipboard", ["Ctrl+C"]),
  command("file.clipboard_cut", "Cut Files to Clipboard", ["Ctrl+X"]),
  command("file.clipboard_paste", "Paste Files", ["Ctrl+V"]),
  command("file.copy", "Copy to Other Pane", ["F5"]),
  command("file.move", "Move to Other Pane", ["F6"]),
  command("file.rename", "Rename in Place", ["Shift+F6"]),
  command("file.trash", "Move to Trash", ["F8"]),
  command("file.copy_path", "Copy Path to Clipboard", []),
  command("file.copy_names", "Copy Names to Clipboard", []),
  command("select.toggle_size", "Calculate Directory Size", ["Space"]),
  command("file.properties", "Properties", []),
];

function ids(entries: ReturnType<typeof projectContextMenu>): string[] {
  return entries.flatMap((entry) => (entry.kind === "command" ? [entry.id] : []));
}

describe("file tools in the desktop context menu", () => {
  it("offers Open With, Copy Names and Properties with short menu labels", () => {
    const projected = projectContextMenu(LIVE_REGISTRY);
    const byId = new Map(
      projected.flatMap((entry) => (entry.kind === "command" ? [[entry.id, entry] as const] : [])),
    );

    for (const [id, title] of [["file.open_with", "Open With…"], ["file.copy_names", "Copy Names"], ["file.properties", "Properties…"]]) {
      expect(LIVE_REGISTRY.find((entry) => entry.id === id), `fixture must carry ${id}`).toBeDefined();
      expect(byId.get(id!)).toMatchObject({ id, title });
    }
  });

  it("places Copy Names beside Copy Path and Properties last", () => {
    const order = ids(projectContextMenu(LIVE_REGISTRY));

    expect(order.indexOf("file.copy_names")).toBe(order.indexOf("file.copy_path") + 1);
    expect(order.at(-1)).toBe("file.properties");
    expect(order.indexOf("file.open_with")).toBe(order.indexOf("file.edit") + 1);
  });

  it("drops the new entries when core does not register them", () => {
    const withoutTools = LIVE_REGISTRY.filter(
      (entry) => !["file.open_with", "file.copy_names", "file.properties"].includes(entry.id),
    );
    const order = ids(projectContextMenu(withoutTools));

    expect(order).not.toContain("file.open_with");
    expect(order).not.toContain("file.copy_names");
    expect(order).not.toContain("file.properties");
    expect(order).toContain("file.copy_path");
  });

  it("keeps the roster the single source of desktop order", () => {
    const rosterIds = CONTEXT_MENU_ROSTER.flatMap((entry) =>
      entry.kind === "command" ? [entry.id] : [],
    );
    expect(ids(projectContextMenu(LIVE_REGISTRY))).toEqual(
      rosterIds.filter((id) => LIVE_REGISTRY.some((command) => command.id === id)),
    );
  });
});
