import { describe, expect, it } from "vitest";
import type { CommandInfo } from "../generated/api";
import {
  CONTEXT_MENU_TEST_ID,
  CONTEXT_MENU_ROSTER,
  contextMenuItemTestId,
  contextMenuSeparatorTestId,
  formatContextMenuShortcut,
  projectContextMenu,
  restorePreviousAvailableFor,
} from "./contextMenuModel";

function command(id: string, title: string, bindings: string[] = []): CommandInfo {
  return { id, title, bindings, category: "File", args_schema: {} };
}

const LIVE_REGISTRY: CommandInfo[] = [
  command("file.clipboard_copy", "Copy Files to Clipboard", ["Ctrl+C"]),
  command("file.clipboard_cut", "Cut Files to Clipboard", ["Ctrl+X"]),
  command("file.clipboard_paste", "Paste Files", ["Ctrl+V"]),
  command("file.trash", "Move to Trash", ["F8", "Delete"]),
  command("file.activate", "Open, Enter or Launch", ["Enter"]),
  command("file.copy_path", "Copy Path", []),
  command("file.edit", "Edit", ["F4"]),
  command("view.open", "View", ["F3"]),
  command("file.copy", "Copy", ["F5"]),
  command("file.move", "Move", ["F6"]),
  command("file.create_link", "Create link", ["Ctrl+Shift+F5"]),
  command("file.rename", "Rename", ["Shift+F6"]),
  command("select.toggle_size", "Calculate Directory Size", ["Space"]),
  command("file.open_with", "Open With", []),
  command("file.system_menu", "System Context Menu", ["Ctrl+Shift+F10"]),
  command("file.copy_names", "Copy Names to Clipboard", []),
  command("file.properties", "Properties", []),
  command("select.restore_previous", "Restore Previous Selection", []),
  command("file.pack", "Pack to Other Pane", ["Alt+F5"]),
  command("view.quick_toggle", "Toggle Quick View", ["Ctrl+Q"]),
  command("shell.open_terminal", "Open Terminal Here", ["F9"]),
  command("vcs.git.commit", "Git: Commit…", []),
  command("vcs.git.pull", "Git: Pull…", []),
  command("vcs.git.push", "Git: Push…", []),
  command("vcs.git.log", "Git: Show Log…", []),
  command("vcs.git.diff", "Git: Diff…", []),
  command("vcs.svn.commit", "SVN: Commit…", []),
  command("vcs.svn.update", "SVN: Update…", []),
  command("vcs.svn.log", "SVN: Show Log…", []),
  command("vcs.svn.diff", "SVN: Diff…", []),
];

describe("context-menu registry projector", () => {
  it("uses the desktop roster order, short menu labels and live bindings (UX-26)", () => {
    // Every roster entry offerable at once, so the projection can be compared
    // against the WHOLE roster: availability-gated entries are opened here on purpose.
    const projected = projectContextMenu(LIVE_REGISTRY, {
      restorePreviousAvailable: true,
      systemMenuAvailable: true,
      gitQuickActionsAvailable: true,
      svnQuickActionsAvailable: true,
      singleFileTarget: true,
    });
    expect(projected.map((entry) => (entry.kind === "command" ? entry.id : "separator"))).toEqual(
      CONTEXT_MENU_ROSTER.map((entry) => (entry.kind === "command" ? entry.id : "separator")),
    );
    expect(projected.find((entry) => entry.kind === "command" && entry.id === "file.system_menu"))
      .toMatchObject({ title: "Windows Explorer Menu…", shortcut: "Shift+Right-click" });
    expect(projected[0]).toMatchObject({
      kind: "command",
      id: "file.activate",
      title: "Open",
      shortcut: "Enter",
    });
    expect(projected.find((entry) => entry.kind === "command" && entry.id === "file.trash"))
      .toMatchObject({ title: "Delete", shortcut: "F8, Delete" });
    const titles = projected.flatMap((entry) => (entry.kind === "command" ? [entry.title] : []));
    for (const label of ["Open", "Cut", "Copy", "Paste", "Rename", "Delete", "Pack…", "Quick View", "Open Terminal Here"]) {
      expect(titles).toContain(label);
    }
    expect(titles).not.toContain("Open, Enter or Launch");
    expect(titles).not.toContain("Toggle Selection and Compute Size");
  });

  it("omits missing commands and keeps unbound commands with an empty shortcut", () => {
    const projected = projectContextMenu([
      command("file.activate", "Open, Enter or Launch", ["Enter"]),
      command("file.copy_path", "Copy Path"),
    ]);
    expect(projected).toEqual([
      {
        kind: "command",
        id: "file.activate",
        title: "Open",
        shortcut: "Enter",
        testId: "context-menu-file-activate",
      },
      { kind: "separator", testId: "context-menu-separator-1" },
      {
        kind: "command",
        id: "file.copy_path",
        title: "Copy Path and Name",
        shortcut: "",
        testId: "context-menu-file-copy-path",
      },
      {
        kind: "command",
        id: "file.copy_path",
        title: "Copy Paths",
        shortcut: "",
        testId: "context-menu-file-copy-paths",
      },
    ]);
  });

  it("offers Restore previous selection only while core says one is available", () => {
    const ids = (options?: Parameters<typeof projectContextMenu>[1]) =>
      projectContextMenu(LIVE_REGISTRY, options).flatMap((entry) =>
        entry.kind === "command" ? [entry.id] : [],
      );
    const gated = "select.restore_previous";
    // Registered and in the roster, but core says a restore would refuse: the
    // pane must not offer an action that answers `RestoreUnavailable`
    // (specs/file-panel — "expose … when available").
    expect(ids()).not.toContain(gated);
    expect(ids({ restorePreviousAvailable: false })).not.toContain(gated);
    // Available: offered, with the live registry's own title — never a label
    // the desktop invented, so it cannot start reading as a file Undo here.
    const live = LIVE_REGISTRY.find((entry) => entry.id === gated);
    expect(live, `fixture must carry ${gated}`).toBeDefined();
    const available = projectContextMenu(LIVE_REGISTRY, { restorePreviousAvailable: true });
    expect(available).toContainEqual(
      expect.objectContaining({ kind: "command", id: gated, title: live!.title }),
    );
    // Gating is availability, not registration: a core that does not register
    // the command offers nothing even while a restore would succeed.
    const unregistered = LIVE_REGISTRY.filter((entry) => entry.id !== gated);
    expect(
      projectContextMenu(unregistered, { restorePreviousAvailable: true }).flatMap((entry) =>
        entry.kind === "command" ? [entry.id] : [],
      ),
    ).not.toContain(gated);
  });

  it("reads restore availability from the tab the menu was opened over", () => {
    // Discriminating fixture: on the left pane the two tabs disagree, and the
    // right pane's same-numbered tab disagrees with the left's — so reading
    // the wrong tab, or the wrong pane, gives a different answer rather than
    // the same one.
    const snapshot = {
      left: {
        tabs: [
          { tab: 1, restore_previous_available: true },
          { tab: 2, restore_previous_available: false },
        ],
      },
      right: { tabs: [{ tab: 1, restore_previous_available: false }] },
    };

    expect(restorePreviousAvailableFor(snapshot, "left", 1)).toBe(true);
    expect(restorePreviousAvailableFor(snapshot, "left", 2)).toBe(false);
    expect(restorePreviousAvailableFor(snapshot, "right", 1)).toBe(false);
    // No snapshot, an unknown tab, or a core that omitted the flag: never
    // offer an action core would refuse.
    expect(restorePreviousAvailableFor(null, "left", 1)).toBe(false);
    expect(restorePreviousAvailableFor(snapshot, "left", 99)).toBe(false);
    const omitted = { left: { tabs: [{ tab: 1 }] }, right: { tabs: [] } };
    expect(restorePreviousAvailableFor(omitted, "left", 1)).toBe(false);
  });

  it("formats every live binding and never invents an unbound label", () => {
    expect(formatContextMenuShortcut(["F8", "Delete"])).toBe("F8, Delete");
    expect(formatContextMenuShortcut([])).toBe("");
  });

  it("derives stable item and separator test ids", () => {
    expect(CONTEXT_MENU_TEST_ID).toBe("context-menu");
    expect(contextMenuItemTestId("file.copy_path")).toBe("context-menu-file-copy-path");
    expect(contextMenuSeparatorTestId(2)).toBe("context-menu-separator-2");
  });

  it("keeps separators semantic and removes orphaned separators", () => {
    const separators = projectContextMenu(LIVE_REGISTRY).filter(
      (entry) => entry.kind === "separator",
    );
    expect(separators).toEqual([
      { kind: "separator", testId: "context-menu-separator-1" },
      { kind: "separator", testId: "context-menu-separator-2" },
      { kind: "separator", testId: "context-menu-separator-3" },
      { kind: "separator", testId: "context-menu-separator-4" },
    ]);
    expect(separators.every((entry) => !("id" in entry))).toBe(true);
    expect(projectContextMenu([command("file.copy", "Copy")])).toEqual([
      {
        kind: "command",
        id: "file.copy",
        title: "Copy to Other Pane…",
        shortcut: "",
        testId: "context-menu-file-copy",
      },
    ]);
  });

  it("projects flat Git or SVN quick-action sections only when available and gates Diff on single-file targets", () => {
    const withVcs: CommandInfo[] = [
      ...LIVE_REGISTRY,
      command("vcs.git.commit", "Git: Commit…"),
      command("vcs.git.pull", "Git: Pull…"),
      command("vcs.git.push", "Git: Push…"),
      command("vcs.git.log", "Git: Show Log…"),
      command("vcs.git.diff", "Git: Diff…"),
      command("vcs.git.revert", "Git: Revert…"),
      command("vcs.svn.commit", "SVN: Commit…"),
      command("vcs.svn.update", "SVN: Update…"),
      command("vcs.svn.log", "SVN: Show Log…"),
      command("vcs.svn.diff", "SVN: Diff…"),
    ];

    // Hidden when neither Git nor SVN is available.
    const plainIds = projectContextMenu(withVcs).flatMap((e) => (e.kind === "command" ? [e.id] : []));
    expect(plainIds.some((id) => id.startsWith("vcs."))).toBe(false);

    // Git single file shows Commit, Pull, Push, Show Log, Diff (no Revert, no SVN).
    const gitSingle = projectContextMenu(withVcs, {
      gitQuickActionsAvailable: true,
      singleFileTarget: true,
    });
    const gitSingleIds = gitSingle.flatMap((e) => (e.kind === "command" ? [e.id] : []));
    expect(gitSingleIds.filter((id) => id.startsWith("vcs."))).toEqual([
      "vcs.git.commit",
      "vcs.git.pull",
      "vcs.git.push",
      "vcs.git.log",
      "vcs.git.diff",
    ]);
    expect(gitSingle.find((e) => e.kind === "command" && e.id === "vcs.git.commit")).toMatchObject({
      title: "Commit…",
    });

    // Git multi-select / folder omits Diff.
    const gitMultiIds = projectContextMenu(withVcs, {
      gitQuickActionsAvailable: true,
      singleFileTarget: false,
    }).flatMap((e) => (e.kind === "command" ? [e.id] : []));
    expect(gitMultiIds.filter((id) => id.startsWith("vcs."))).toEqual([
      "vcs.git.commit",
      "vcs.git.pull",
      "vcs.git.push",
      "vcs.git.log",
    ]);

    // SVN single file shows Commit, Update, Show Log, Diff (no Git).
    const svnSingleIds = projectContextMenu(withVcs, {
      svnQuickActionsAvailable: true,
      singleFileTarget: true,
    }).flatMap((e) => (e.kind === "command" ? [e.id] : []));
    expect(svnSingleIds.filter((id) => id.startsWith("vcs."))).toEqual([
      "vcs.svn.commit",
      "vcs.svn.update",
      "vcs.svn.log",
      "vcs.svn.diff",
    ]);
  });
});
