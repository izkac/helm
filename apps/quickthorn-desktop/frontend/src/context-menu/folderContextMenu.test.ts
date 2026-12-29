import { describe, expect, it, vi } from "vitest";

import type { CommandInfo, ContextScope, FolderTarget } from "../generated/api";
import type { ContextMenuCommand } from "./contextMenuModel";
import {
  activateFolderContextMenuCommand,
  folderContextPrepareArgs,
  folderMenuAction,
  projectFolderContextMenu,
  type FolderContextMenuIntent,
  type FolderMenuAction,
} from "./folderContextMenu";

const origin = {} as HTMLElement;

function command(id: string, title: string, bindings: string[] = []): CommandInfo {
  return { id, title, category: "File", bindings, args_schema: {} } as CommandInfo;
}

const registry: CommandInfo[] = [
  command("file.clipboard_paste", "Paste Files", ["Ctrl+V"]),
  command("file.mkdir", "New Folder", ["F7"]),
  command("file.create", "New File", ["Shift+F4"]),
  command("nav.refresh", "Refresh", ["Ctrl+R"]),
  command("view.sort", "Sort By", ["Ctrl+F3"]),
  command("file.system_menu", "System Context Menu", ["Ctrl+Shift+F10"]),
  command("file.properties", "Properties", ["Alt+Enter"]),
  // Row actions that must never appear on the folder menu.
  command("file.copy", "Copy to Other Pane", ["F5"]),
  command("file.trash", "Move to Trash", ["F8"]),
];

const folder: FolderTarget = { pane: "right", tab: 42, source_id: 7, path: "/home/user/projects" };

function scope(overrides: Partial<ContextScope> = {}): ContextScope {
  return { count: 1, name: "projects", token: 91, revision: 4, parent_only: false, folder, ...overrides };
}

function intent(overrides: Partial<FolderContextMenuIntent> = {}): FolderContextMenuIntent {
  return {
    kind: "folder",
    side: "right",
    tab: 42,
    source: { pane: "right", tab: 42, source_id: 7, generation: 3, fallback_index: null },
    anchor: { x: 10, y: 20 },
    origin,
    scope: scope(),
    ...overrides,
  };
}

function commands(entries: ReturnType<typeof projectFolderContextMenu>): ContextMenuCommand[] {
  return entries.filter((entry): entry is ContextMenuCommand => entry.kind === "command");
}

function entry(id: string, key?: string): ContextMenuCommand {
  const found = commands(projectFolderContextMenu(registry)).find(
    (candidate) => candidate.id === id && (key == null || candidate.args?.key === key),
  );
  if (found == null) throw new Error(`folder menu has no ${id} ${key ?? ""}`);
  return found;
}

describe("folder context capture", () => {
  it("prepares a typed folder scope from the rendered listing, never a row index", () => {
    const args = folderContextPrepareArgs(intent());

    // No generation: it moves on every landed batch or sort, which does not
    // change the folder, so core compares the listing identity instead.
    expect(args).toEqual({ folder: true, pane: "right", tab: 42, source_id: 7 });
    expect(Object.prototype.hasOwnProperty.call(args, "index")).toBe(false);
  });
});

describe("folder context menu roster", () => {
  it("offers Paste, New folder, New file, Refresh, Sort and Properties from the live registry", () => {
    const projected = commands(projectFolderContextMenu(registry));

    expect(projected.map((item) => item.id)).toEqual([
      "file.clipboard_paste",
      "file.mkdir",
      "file.create",
      "nav.refresh",
      "view.sort",
      "view.sort",
      "view.sort",
      "view.sort",
      "file.properties",
    ]);
    expect(projected.map((item) => item.args?.key).filter(Boolean)).toEqual(["Name", "Ext", "Mtime", "Size"]);
    expect(projected.find((item) => item.id === "file.mkdir")?.title).toBe("New Folder");
    expect(projected.find((item) => item.id === "file.mkdir")?.shortcut).toBe("F7");
    // Every sort item is labelled from the registry title plus its column.
    for (const item of projected.filter((candidate) => candidate.id === "view.sort")) {
      expect(item.title.startsWith("Sort By ")).toBe(true);
    }
    expect(new Set(projected.map((item) => item.testId)).size).toBe(projected.length);
    expect(projected.some((item) => item.id === "file.copy" || item.id === "file.trash")).toBe(false);
  });

  it("omits commands missing from the registry", () => {
    const projected = commands(
      projectFolderContextMenu(registry.filter((item) => item.id !== "file.create")),
    );
    expect(projected.some((item) => item.id === "file.create")).toBe(false);
  });

  it("disables Paste with a reason while a clipboard action is pending", () => {
    const busy = commands(projectFolderContextMenu(registry, { clipboardBusy: true }));
    const idle = commands(projectFolderContextMenu(registry, { clipboardBusy: false }));

    expect(busy.find((item) => item.id === "file.clipboard_paste")?.disabledReason).toMatch(/pending/i);
    expect(idle.find((item) => item.id === "file.clipboard_paste")?.disabledReason).toBeUndefined();
    // Nothing else depends on the clipboard.
    expect(busy.filter((item) => item.disabledReason != null).map((item) => item.id)).toEqual([
      "file.clipboard_paste",
    ]);
  });
});

describe("folder context menu actions target the captured folder", () => {
  it("maps every folder action to the captured folder, never to marked files", () => {
    expect(folderMenuAction(entry("file.properties"), scope())).toEqual({ kind: "properties", folder });
    expect(folderMenuAction(entry("file.clipboard_paste"), scope())).toEqual({
      kind: "paste",
      destination: { pane: folder.pane, tab: folder.tab, path: folder.path },
    });
    expect(folderMenuAction(entry("file.mkdir"), scope())).toEqual({ kind: "name", id: "file.mkdir", token: 91 });
    expect(folderMenuAction(entry("file.create"), scope())).toEqual({ kind: "name", id: "file.create", token: 91 });
    expect(folderMenuAction(entry("nav.refresh"), scope())).toEqual({ kind: "execute", id: "nav.refresh" });
    expect(folderMenuAction(entry("view.sort", "Size"), scope())).toEqual({
      kind: "execute",
      id: "view.sort",
      args: { key: "Size" },
    });
  });

  it("refuses without a typed folder scope", () => {
    expect(folderMenuAction(entry("file.properties"), scope({ folder: undefined }))).toBeNull();
  });

  it("validates, closes, then performs the folder action", async () => {
    const order: string[] = [];
    const performed: FolderMenuAction[] = [];
    const accepted = await activateFolderContextMenuCommand(intent(), entry("file.properties"), {
      validate: async (current) => {
        order.push(`validate:${current.scope?.token}`);
        return true;
      },
      close: () => order.push("close"),
      isCurrent: () => true,
      perform: async (action) => {
        order.push("perform");
        performed.push(action);
      },
    });

    expect(accepted).toBe(true);
    expect(order).toEqual(["validate:91", "close", "perform"]);
    expect(performed).toEqual([{ kind: "properties", folder }]);
  });

  it("refuses a stale folder context without performing anything", async () => {
    const perform = vi.fn(async () => undefined);
    const close = vi.fn();
    const accepted = await activateFolderContextMenuCommand(intent(), entry("nav.refresh"), {
      validate: async () => false,
      close,
      isCurrent: () => true,
      perform,
    });

    expect(accepted).toBe(false);
    expect(close).toHaveBeenCalled();
    expect(perform).not.toHaveBeenCalled();
  });

  it("does nothing for a disabled entry or a pane that is no longer current", async () => {
    const perform = vi.fn(async () => undefined);
    const validate = vi.fn(async () => true);
    const busyPaste = commands(projectFolderContextMenu(registry, { clipboardBusy: true })).find(
      (item) => item.id === "file.clipboard_paste",
    );
    if (busyPaste == null) throw new Error("fixture needs Paste");

    await expect(
      activateFolderContextMenuCommand(intent(), busyPaste, { validate, close: () => {}, isCurrent: () => true, perform }),
    ).resolves.toBe(false);
    await expect(
      activateFolderContextMenuCommand(intent(), entry("nav.refresh"), {
        validate,
        close: () => {},
        isCurrent: () => false,
        perform,
      }),
    ).resolves.toBe(false);
    expect(perform).not.toHaveBeenCalled();
  });

  it("includes Windows Explorer Menu only when systemMenuAvailable is true and maps it to systemMenu", () => {
    const withoutSystem = commands(projectFolderContextMenu(registry));
    expect(withoutSystem.some((item) => item.id === "file.system_menu")).toBe(false);

    const withSystem = commands(projectFolderContextMenu(registry, { systemMenuAvailable: true }));
    const item = withSystem.find((entry) => entry.id === "file.system_menu");
    expect(item).toMatchObject({
      title: "Windows Explorer Menu…",
      shortcut: "Shift+Right-click",
    });
    expect(folderMenuAction(item!, scope())).toEqual({ kind: "systemMenu", folder });
  });

  it("projects flat Git or SVN folder quick actions when available and maps them to captured folder scope", () => {
    const withVcs: CommandInfo[] = [
      ...registry,
      command("vcs.git.commit", "Git: Commit…"),
      command("vcs.git.pull", "Git: Pull…"),
      command("vcs.git.push", "Git: Push…"),
      command("vcs.git.log", "Git: Show Log…"),
      command("vcs.git.diff", "Git: Diff…"),
      command("vcs.svn.commit", "SVN: Commit…"),
      command("vcs.svn.update", "SVN: Update…"),
      command("vcs.svn.log", "SVN: Show Log…"),
    ];

    expect(commands(projectFolderContextMenu(withVcs)).some((item) => item.id.startsWith("vcs."))).toBe(false);

    const gitItems = commands(projectFolderContextMenu(withVcs, { gitQuickActionsAvailable: true }));
    expect(gitItems.filter((item) => item.id.startsWith("vcs.")).map((item) => item.id)).toEqual([
      "vcs.git.commit",
      "vcs.git.pull",
      "vcs.git.push",
      "vcs.git.log",
    ]);
    const commitItem = gitItems.find((item) => item.id === "vcs.git.commit")!;
    expect(commitItem.title).toBe("Commit…");
    const capturedScope = scope();
    expect(folderMenuAction(commitItem, capturedScope)).toEqual({
      kind: "execute",
      id: "vcs.git.commit",
      args: { scope: capturedScope },
    });

    const svnItems = commands(projectFolderContextMenu(withVcs, { svnQuickActionsAvailable: true }));
    expect(svnItems.filter((item) => item.id.startsWith("vcs.")).map((item) => item.id)).toEqual([
      "vcs.svn.commit",
      "vcs.svn.update",
      "vcs.svn.log",
    ]);
  });
});
