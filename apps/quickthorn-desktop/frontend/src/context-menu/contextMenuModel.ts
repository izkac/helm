import type { CommandInfo } from "../generated/api";

export interface ContextMenuRosterCommand {
  kind: "command";
  id: string;
}

export interface ContextMenuSeparator {
  kind: "separator";
  testId: string;
}

export interface ContextMenuCommand extends ContextMenuRosterCommand {
  title: string;
  shortcut: string;
  testId: string;
  /** Arguments this entry dispatches with (the folder menu's Sort columns). */
  args?: Record<string, unknown>;
  /** Set while the action is unavailable; shown beside it, and it never activates. */
  disabledReason?: string;
}

export type ContextMenuRosterEntry =
  | (ContextMenuRosterCommand & { alias?: { title: string; testId: string } })
  | { kind: "separator" };
export type ContextMenuEntry = ContextMenuCommand | ContextMenuSeparator;

export const CONTEXT_MENU_TEST_ID = "context-menu";

/**
 * Per-pane availability the projector gates entries on, read from the core
 * snapshot of the tab the menu was opened over. Bounded flags only — never the
 * state behind them.
 */
export interface ContextMenuAvailability {
  /** `TabSnapshot.restore_previous_available` for that tab. */
  restorePreviousAvailable?: boolean;
  /** True on Windows where the isolated Explorer context menu host is available. */
  systemMenuAvailable?: boolean;
  /** `TabSnapshot.git_quick_actions_available` for that tab. */
  gitQuickActionsAvailable?: boolean;
  /** `TabSnapshot.svn_quick_actions_available` for that tab. */
  svnQuickActionsAvailable?: boolean;
  /** True when the context menu targets a single file row (gates `Diff…`). */
  singleFileTarget?: boolean;
  /** User-defined commands from `commands.toml`, appended as a flat section. */
  userCommands?: readonly { id: string; title: string }[];
}

/** Desktop-owned order; shortcut hints still come from the live registry. */
export const CONTEXT_MENU_ROSTER: readonly ContextMenuRosterEntry[] = [
  { kind: "command", id: "file.activate" },
  { kind: "command", id: "view.open" },
  { kind: "command", id: "view.quick_toggle" },
  { kind: "command", id: "file.edit" },
  { kind: "command", id: "file.open_with" },
  { kind: "command", id: "file.system_menu" },
  { kind: "separator" },
  { kind: "command", id: "file.clipboard_cut" },
  { kind: "command", id: "file.clipboard_copy" },
  { kind: "command", id: "file.clipboard_paste" },
  { kind: "separator" },
  { kind: "command", id: "file.copy" },
  { kind: "command", id: "file.move" },
  { kind: "command", id: "file.pack" },
  { kind: "command", id: "file.create_link" },
  { kind: "command", id: "file.rename" },
  { kind: "command", id: "file.trash" },
  { kind: "separator" },
  { kind: "command", id: "file.copy_path" },
  { kind: "command", id: "file.copy_names" },
  { kind: "command", id: "file.copy_path", alias: { title: "Copy Paths", testId: "context-menu-file-copy-paths" } },
  { kind: "command", id: "select.toggle_size" },
  { kind: "command", id: "select.restore_previous" },
  { kind: "separator" },
  { kind: "command", id: "vcs.git.commit" },
  { kind: "command", id: "vcs.git.pull" },
  { kind: "command", id: "vcs.git.push" },
  { kind: "command", id: "vcs.git.log" },
  { kind: "command", id: "vcs.git.diff" },
  { kind: "separator" },
  { kind: "command", id: "vcs.svn.commit" },
  { kind: "command", id: "vcs.svn.update" },
  { kind: "command", id: "vcs.svn.log" },
  { kind: "command", id: "vcs.svn.diff" },
  { kind: "separator" },
  { kind: "command", id: "shell.open_terminal" },
  { kind: "command", id: "file.properties" },
];

/**
 * Short menu words (UX-26). Registry titles are written for the palette,
 * where "Open, Enter or Launch" or "Toggle Selection and Compute Size" must
 * stand alone; a menu over one row says "Open". An id without an entry here
 * falls back to its registry title — on purpose for Restore Previous
 * Selection, whose live wording keeps it from reading as a file Undo.
 */
export const CONTEXT_MENU_LABELS: Readonly<Record<string, string>> = {
  "file.activate": "Open",
  "view.open": "View",
  "view.quick_toggle": "Quick View",
  "file.edit": "Edit",
  "file.open_with": "Open With…",
  "file.system_menu": "Windows Explorer Menu…",
  "file.clipboard_cut": "Cut",
  "file.clipboard_copy": "Copy",
  "file.clipboard_paste": "Paste",
  "file.copy": "Copy to Other Pane…",
  "file.move": "Move to Other Pane…",
  "file.pack": "Pack…",
  "file.create_link": "Create link...",
  "file.rename": "Rename",
  "file.trash": "Delete",
  "file.copy_path": "Copy Path and Name",
  "file.copy_names": "Copy Names",
  "select.toggle_size": "Select and Size",
  "vcs.git.commit": "Commit…",
  "vcs.git.pull": "Pull…",
  "vcs.git.push": "Push…",
  "vcs.git.log": "Show Log…",
  "vcs.git.diff": "Diff…",
  "vcs.svn.commit": "Commit…",
  "vcs.svn.update": "Update…",
  "vcs.svn.log": "Show Log…",
  "vcs.svn.diff": "Diff…",
  "shell.open_terminal": "Open Terminal Here",
  "file.properties": "Properties…",
};

/**
 * Roster ids the pane offers only while core says the action would succeed.
 *
 * `select.restore_previous` refuses with `RestoreUnavailable` unless the tab
 * still holds a restorable selection, and `TabSnapshot.restore_previous_available`
 * is core's own answer to exactly that question — so the menu asks core rather
 * than guessing. `specs/file-panel`: "expose a named Restore previous selection
 * action **when available**".
 *
 * Availability, not registration: an id missing from the live registry is
 * already dropped below, and that is a different reason.
 */
const AVAILABILITY_GATED: Readonly<Record<string, keyof ContextMenuAvailability>> = {
  "select.restore_previous": "restorePreviousAvailable",
  "file.system_menu": "systemMenuAvailable",
  "vcs.git.commit": "gitQuickActionsAvailable",
  "vcs.git.pull": "gitQuickActionsAvailable",
  "vcs.git.push": "gitQuickActionsAvailable",
  "vcs.git.log": "gitQuickActionsAvailable",
  "vcs.git.diff": "gitQuickActionsAvailable",
  "vcs.svn.commit": "svnQuickActionsAvailable",
  "vcs.svn.update": "svnQuickActionsAvailable",
  "vcs.svn.log": "svnQuickActionsAvailable",
  "vcs.svn.diff": "svnQuickActionsAvailable",
};

const SINGLE_FILE_ONLY_IDS = new Set(["vcs.git.diff", "vcs.svn.diff"]);

/**
 * The bounded shape [`restorePreviousAvailableFor`] reads out of a workspace
 * snapshot — `WorkspaceSnapshot` satisfies it. Spelled out rather than
 * imported whole so it is obvious that the menu reads only bounded flags from
 * the panes.
 */
export interface ContextMenuAvailabilitySnapshot {
  left: {
    tabs: readonly {
      tab: number;
      restore_previous_available?: boolean;
      git_quick_actions_available?: boolean;
      svn_quick_actions_available?: boolean;
    }[];
  };
  right: {
    tabs: readonly {
      tab: number;
      restore_previous_available?: boolean;
      git_quick_actions_available?: boolean;
      svn_quick_actions_available?: boolean;
    }[];
  };
}

/**
 * `TabSnapshot.restore_previous_available` for the tab the menu was opened
 * over — **that** tab, not whichever one is active now, because a menu can
 * still be open over a tab the user has since left.
 *
 * False when there is no snapshot or no such tab: the pane must never offer an
 * action core would refuse.
 */
export function restorePreviousAvailableFor(
  snapshot: ContextMenuAvailabilitySnapshot | null | undefined,
  side: "left" | "right",
  tab: number,
): boolean {
  if (snapshot == null) return false;
  const column = side === "left" ? snapshot.left : snapshot.right;
  return column.tabs.find((candidate) => candidate.tab === tab)?.restore_previous_available === true;
}

/**
 * Bounded per-tab Git/SVN quick-action availability projected by core without
 * spawning any subprocess on menu open.
 */
export function vcsQuickActionsAvailableFor(
  snapshot: ContextMenuAvailabilitySnapshot | null | undefined,
  side: "left" | "right",
  tab: number,
): { git: boolean; svn: boolean } {
  if (snapshot == null) return { git: false, svn: false };
  const column = side === "left" ? snapshot.left : snapshot.right;
  const entry = column.tabs.find((candidate) => candidate.tab === tab);
  return {
    git: entry?.git_quick_actions_available === true,
    svn: entry?.svn_quick_actions_available === true,
  };
}

function slugId(id: string): string {
  return id.replace(/[._]/g, "-");
}

export function contextMenuItemTestId(id: string): string {
  return `context-menu-${slugId(id)}`;
}

export function contextMenuSeparatorTestId(index: number): string {
  return `context-menu-separator-${index}`;
}

export function formatContextMenuShortcut(bindings: readonly string[]): string {
  return bindings.join(", ");
}

/** Join the fixed roster to live records, omitting missing commands and empty groups. */
export function projectContextMenu(
  commands: readonly CommandInfo[],
  options?: { parentOnly?: boolean } & ContextMenuAvailability,
): ContextMenuEntry[] {
  const byId = new Map(commands.map((command) => [command.id, command]));
  const groups: ContextMenuCommand[][] = [[]];
  const parentOnlyIds = new Set(["file.activate"]);

  for (const rosterEntry of CONTEXT_MENU_ROSTER) {
    if (rosterEntry.kind === "separator") {
      groups.push([]);
      continue;
    }
    if (options?.parentOnly && !parentOnlyIds.has(rosterEntry.id)) continue;
    const gate = AVAILABILITY_GATED[rosterEntry.id];
    if (gate != null && options?.[gate] !== true) continue;
    if (SINGLE_FILE_ONLY_IDS.has(rosterEntry.id) && options?.singleFileTarget !== true) continue;
    const command = byId.get(rosterEntry.id);
    if (command == null) continue;
    const shortcut =
      command.id === "file.system_menu"
        ? "Shift+Right-click"
        : formatContextMenuShortcut(command.bindings);
    groups[groups.length - 1]?.push({
      kind: "command",
      id: command.id,
      title: rosterEntry.alias?.title ?? CONTEXT_MENU_LABELS[command.id] ?? command.title,
      shortcut,
      testId: rosterEntry.alias?.testId ?? contextMenuItemTestId(command.id),
    });
  }

  if (!options?.parentOnly && options?.userCommands && options.userCommands.length > 0) {
    groups.push(
      options.userCommands.map((cmd): ContextMenuCommand => ({
        kind: "command",
        id: `user:${cmd.id}`,
        title: cmd.title,
        shortcut: "",
        testId: contextMenuItemTestId(`user.${cmd.id}`),
      })),
    );
  }

  return groups
    .filter((group) => group.length > 0)
    .flatMap((group, index) =>
      index === 0
        ? group
        : [{ kind: "separator", testId: contextMenuSeparatorTestId(index) }, ...group],
    );
}
