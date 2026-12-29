import { describe, expect, it } from "vitest";
import type { CommandInfo } from "../generated/api";
import {
  CONTEXT_MENU_ROSTER,
  projectContextMenu,
} from "./contextMenuModel";

function command(id: string, title: string, bindings: string[] = []): CommandInfo {
  return { id, title, bindings, category: "File", args_schema: {} };
}

describe("context menu Open item is shared activation", () => {
  it("leads the roster with file.activate, labelled plainly Open (UX-26)", () => {
    const first = CONTEXT_MENU_ROSTER.find((entry) => entry.kind === "command");
    expect(first).toMatchObject({ kind: "command", id: "file.activate" });
    expect(first).not.toMatchObject({ id: "nav.enter" });

    const liveTitle = "Open, Enter or Launch";
    const projected = projectContextMenu([
      command("file.activate", liveTitle, ["Enter"]),
      command("view.open", "View", ["F3"]),
    ]);
    expect(projected[0]).toMatchObject({
      kind: "command",
      id: "file.activate",
      title: "Open",
      shortcut: "Enter",
    });
  });

  it("parent-only Open uses file.activate, not navigation-only nav.enter", () => {
    const projected = projectContextMenu(
      [
        command("file.copy", "Copy"),
        command("nav.enter", "Enter Directory or Archive"),
        command("file.activate", "Open, Enter or Launch"),
        command("view.open", "View"),
      ],
      { parentOnly: true },
    );
    const ids = projected.filter((entry) => entry.kind === "command").map((entry) => entry.id);
    expect(ids).toEqual(["file.activate"]);
    expect(ids).not.toContain("nav.enter");
    expect(ids).not.toContain("file.copy");
  });
});
