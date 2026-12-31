import { describe, expect, it } from "vitest";

import type { CommandInfo } from "../generated/api";
import {
  clampToolsPopoverBounds,
  toolbarToolsGroups,
  toolbarToolsItemTestId,
  GIT_CHANGES_TOOL_ID,
  withVcsChanges,
} from "./toolsMenu";

function cmd(id: string, title: string, bindings: string[] = []): CommandInfo {
  return { id, title, category: "Selection", bindings, args_schema: {} };
}

describe("toolbarToolsGroups", () => {
  it("projects space-usage and compare/batch commands from the live registry", () => {
    const groups = toolbarToolsGroups([
      cmd("select.calculate_all_dir_sizes", "Calculate All Directory Sizes", ["Alt+Shift+Enter"]),
      cmd("select.clear_dir_sizes", "Clear Directory Sizes", []),
      cmd("panel.compare_dirs", "Compare Directories", ["Shift+F2"]),
      cmd("compare.files", "Compare Files by Content", []),
      cmd("sync.start", "Compare Directory Trees", []),
      cmd("file.multi_rename.preview", "Multi-Rename Preview", ["Ctrl+M"]),
      cmd("clipboard.clear", "Clear Clipboard", []),
    ]);

    expect(groups.map((g) => g.heading)).toEqual(["Space usage", "Compare & batch", "Privacy"]);
    expect(groups[0]?.actions.map((a) => [a.id, a.title, a.binding])).toEqual([
      ["select.calculate_all_dir_sizes", "Calculate All Directory Sizes", "Alt+Shift+Enter"],
      ["select.clear_dir_sizes", "Clear Directory Sizes", null],
    ]);
    expect(groups[1]?.actions.map((a) => [a.id, a.binding])).toEqual([
      ["panel.compare_dirs", "Shift+F2"],
      ["compare.files", null],
      ["sync.start", null],
      ["file.multi_rename.preview", "Ctrl+M"],
    ]);
    expect(groups[2]?.actions.map((a) => [a.id, a.title])).toEqual([["clipboard.clear", "Clear Clipboard"]]);
    expect(toolbarToolsItemTestId("select.calculate_all_dir_sizes")).toBe(
      "toolbar-tools-menu-select-calculate-all-dir-sizes",
    );
  });

  it("omits missing or untitled commands and drops empty groups", () => {
    const groups = toolbarToolsGroups([
      cmd("select.calculate_all_dir_sizes", "Calculate All Directory Sizes", ["Alt+Shift+Enter"]),
      cmd("select.clear_dir_sizes", "   ", []),
    ]);
    expect(groups).toHaveLength(1);
    expect(groups[0]?.heading).toBe("Space usage");
    expect(groups[0]?.actions.map((a) => a.id)).toEqual(["select.calculate_all_dir_sizes"]);
  });

  it("lists Git Changes under Version control only while Git integration is on", () => {
    const base = toolbarToolsGroups([cmd("panel.compare_dirs", "Compare Directories", ["Shift+F2"])]);
    expect(withVcsChanges(base, false, false)).toEqual(base);
    const groups = withVcsChanges(base, true, false);
    expect(groups.map((g) => g.heading)).toEqual(["Compare & batch", "Version control"]);
    expect(groups[1]?.actions).toEqual([
      { id: GIT_CHANGES_TOOL_ID, title: "Git Changes", binding: null, icon: "gitBranch" },
    ]);
    expect(toolbarToolsItemTestId(GIT_CHANGES_TOOL_ID)).toBe("toolbar-tools-menu-vcs-git-changes");
  });

  it("adds SVN independently of Git in the same Version control group", () => {
    expect(withVcsChanges([], false, true)).toEqual([{
      heading: "Version control",
      actions: [{ id: "vcs.svn_changes", title: "SVN Changes", binding: null, icon: "gitBranch" }],
    }]);
    const both = withVcsChanges([], true, true);
    expect(both).toHaveLength(1);
    expect(both[0]?.actions.map(action => action.id)).toEqual(["vcs.git_changes", "vcs.svn_changes"]);
  });

  it("clamps the left-aligned Tools popover inside the viewport", () => {
    const wide = clampToolsPopoverBounds({
      trigger: { left: 320, top: 4, right: 400, bottom: 32 },
      viewport: { width: 1280, height: 800 },
    });
    expect(wide).toEqual({
      left: 320,
      top: 36,
      width: 384, // Room for Calculate All Directory Sizes and Alt+Shift+Enter.
      maxHeight: 800 - 12 - 36,
    });

    const narrow = clampToolsPopoverBounds({
      trigger: { left: 260, top: 4, right: 300, bottom: 32 },
      viewport: { width: 340, height: 480 },
    });
    expect(narrow.left).toBe(12);
    expect(narrow.width).toBe(316);
  });
});
