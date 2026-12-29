import { describe, expect, it } from "vitest";
import type { CommandInfo } from "../generated/api";
import { projectContextMenu } from "./contextMenuModel";

function command(id: string, title: string): CommandInfo {
  return { id, title, bindings: [], category: "File", args_schema: {} };
}

describe("parent-only context menu projection", () => {
  it("keeps navigation/folder actions and drops mark and copy-as-selection commands", () => {
    const projected = projectContextMenu(
      [
        command("file.copy", "Copy"),
        command("file.copy_names", "Copy Names"),
        command("file.move", "Move"),
        command("select.toggle_size", "Calculate Size"),
        command("nav.enter", "Enter Directory or Archive"),
        command("file.activate", "Open, Enter or Launch"),
        command("view.open", "View"),
        command("file.clipboard_copy", "Clipboard Copy"),
      ],
      { parentOnly: true },
    );
    const ids = projected.filter((entry) => entry.kind === "command").map((entry) => entry.id);
    expect(ids).toEqual(["file.activate"]);
    expect(ids).not.toContain("nav.enter");
    expect(ids).not.toContain("file.copy");
    expect(ids).not.toContain("file.copy_names");
    expect(ids).not.toContain("select.toggle_size");
  });
});
