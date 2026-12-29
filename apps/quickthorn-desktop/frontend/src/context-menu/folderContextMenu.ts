/**
 * Folder (pane background) context menu.
 *
 * A right-click on pane background captures the pane's **current folder**
 * through core (`select.context_prepare {"folder":true}`), which answers a
 * typed `ContextScope.folder`. Every action here targets that captured folder —
 * never the pane's marked files — and every action validates the scope first
 * (`select.context_validate`), so a pane that navigated, changed tab or
 * replaced its listing refuses instead of acting on whatever it shows now.
 */
import type {
  CommandInfo,
  ContextScope,
  FileDestination,
  FileSource,
  FolderTarget,
  PaneSide,
  SortKey,
} from "../generated/api";
import { FED_REFRESH_REASON } from "../panel/fedPaneRestrictions";
import type { Point } from "./contextMenuGeometry";
import {
  contextMenuItemTestId,
  contextMenuSeparatorTestId,
  formatContextMenuShortcut,
  type ContextMenuCommand,
  type ContextMenuEntry,
} from "./contextMenuModel";

/** A background right-click: the pane's current folder, never a row. */
export interface FolderContextMenuIntent {
  kind: "folder";
  side: PaneSide;
  tab: number;
  /** The rendered listing identity the click saw (`fallback_index` is null). */
  source: FileSource;
  anchor: Point;
  origin: HTMLElement;
  /** Core's captured scope; `scope.folder` is the typed target. */
  scope?: ContextScope;
}

/** Shown when an action is chosen after the pane moved away from the folder. */
export const FOLDER_MENU_STALE_MESSAGE =
  "The folder changed after this menu opened. Open the menu again.";

const CLIPBOARD_PENDING_REASON = "A clipboard action is already pending.";

/** Per-open availability the projection gates entries on. */
export interface FolderMenuAvailability {
  /** The shell's clipboard controller is still finishing another action. */
  clipboardBusy?: boolean;
  /** The pane shows fed find results: Refresh would drop them. */
  fed?: boolean;
  /** True on Windows where the isolated Explorer context menu host is available. */
  systemMenuAvailable?: boolean;
  /** `TabSnapshot.git_quick_actions_available` for the captured folder's tab. */
  gitQuickActionsAvailable?: boolean;
  /** `TabSnapshot.svn_quick_actions_available` for the captured folder's tab. */
  svnQuickActionsAvailable?: boolean;
  /** User-defined commands from `commands.toml`, appended as a flat section. */
  userCommands?: readonly { id: string; title: string }[];
}

type FolderRosterEntry =
  | { kind: "command"; id: string; sort?: { key: SortKey; label: string } }
  | { kind: "separator" };

const SORT_COLUMNS: readonly { key: SortKey; label: string }[] = [
  { key: "Name", label: "Name" },
  { key: "Ext", label: "Extension" },
  { key: "Mtime", label: "Modified" },
  { key: "Size", label: "Size" },
];

/** Desktop-owned order; titles and bindings come from the live registry. */
export const FOLDER_CONTEXT_MENU_ROSTER: readonly FolderRosterEntry[] = [
  { kind: "command", id: "file.clipboard_paste" },
  { kind: "separator" },
  { kind: "command", id: "file.mkdir" },
  { kind: "command", id: "file.create" },
  { kind: "command", id: "hotlist.add" },
  { kind: "separator" },
  { kind: "command", id: "nav.refresh" },
  ...SORT_COLUMNS.map((sort): FolderRosterEntry => ({ kind: "command", id: "view.sort", sort })),
  { kind: "separator" },
  { kind: "command", id: "vcs.git.commit" },
  { kind: "command", id: "vcs.git.pull" },
  { kind: "command", id: "vcs.git.push" },
  { kind: "command", id: "vcs.git.log" },
  { kind: "separator" },
  { kind: "command", id: "vcs.svn.commit" },
  { kind: "command", id: "vcs.svn.update" },
  { kind: "command", id: "vcs.svn.log" },
  { kind: "separator" },
  { kind: "command", id: "file.system_menu" },
  { kind: "command", id: "file.properties" },
];

const FOLDER_VCS_LABELS: Readonly<Record<string, string>> = {
  "vcs.git.commit": "Commit…",
  "vcs.git.pull": "Pull…",
  "vcs.git.push": "Push…",
  "vcs.git.log": "Show Log…",
  "vcs.svn.commit": "Commit…",
  "vcs.svn.update": "Update…",
  "vcs.svn.log": "Show Log…",
};

/** Core arguments for capturing the folder: identity only, never a row index. */
export function folderContextPrepareArgs(intent: FolderContextMenuIntent): Record<string, unknown> {
  return {
    folder: true,
    pane: intent.side,
    tab: intent.tab,
    source_id: intent.source.source_id,
  };
}

export function formatFolderContextMenuScope(scope: Pick<ContextScope, "name">): string {
  return `Folder · ${scope.name}`;
}

/** Join the folder roster to live registry records, omitting missing commands. */
export function projectFolderContextMenu(
  commands: readonly CommandInfo[],
  availability: FolderMenuAvailability = {},
): ContextMenuEntry[] {
  const byId = new Map(commands.map((command) => [command.id, command]));
  const groups: ContextMenuCommand[][] = [[]];
  for (const rosterEntry of FOLDER_CONTEXT_MENU_ROSTER) {
    if (rosterEntry.kind === "separator") {
      groups.push([]);
      continue;
    }
    const command = byId.get(rosterEntry.id);
    if (command == null) continue;
    if (command.id === "file.system_menu" && availability.systemMenuAvailable !== true) continue;
    if (command.id.startsWith("vcs.git.") && availability.gitQuickActionsAvailable !== true) continue;
    if (command.id.startsWith("vcs.svn.") && availability.svnQuickActionsAvailable !== true) continue;
    const sort = rosterEntry.sort;
    const entry: ContextMenuCommand = {
      kind: "command",
      id: command.id,
      title:
        command.id === "file.system_menu"
          ? "Windows Explorer Menu…"
          : FOLDER_VCS_LABELS[command.id] ??
            (sort == null ? command.title : `${command.title} ${sort.label}`),
      // The registry lists all Sort chords on one id without saying which
      // column each binds, so a column item shows none rather than a guess.
      shortcut:
        command.id === "file.system_menu"
          ? "Shift+Right-click"
          : sort == null
            ? formatContextMenuShortcut(command.bindings)
            : "",
      testId: contextMenuItemTestId(
        sort == null ? `folder.${command.id}` : `folder.${command.id}.${sort.key.toLowerCase()}`,
      ),
    };
    if (sort != null) entry.args = { key: sort.key };
    if (command.id === "file.clipboard_paste" && availability.clipboardBusy === true) {
      entry.disabledReason = CLIPBOARD_PENDING_REASON;
    }
    if (command.id === "nav.refresh" && availability.fed === true) {
      entry.disabledReason = FED_REFRESH_REASON;
    }
    groups[groups.length - 1]?.push(entry);
  }
  if (availability.userCommands && availability.userCommands.length > 0) {
    groups.push(
      availability.userCommands.map((cmd): ContextMenuCommand => ({
        kind: "command",
        id: `user:${cmd.id}`,
        title: cmd.title,
        shortcut: "",
        testId: contextMenuItemTestId(`folder.user.${cmd.id}`),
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

/** What the shell does for one folder entry, addressed to the captured folder. */
export type FolderMenuAction =
  | { kind: "paste"; destination: FileDestination }
  | { kind: "name"; id: string; token: number }
  | { kind: "execute"; id: string; args?: Record<string, unknown> }
  | { kind: "properties"; folder: FolderTarget }
  | { kind: "systemMenu"; folder: FolderTarget }
  | { kind: "userCommand"; id: string; scope: ContextScope };

/** Map an entry to its folder action; `null` without a typed folder scope. */
export function folderMenuAction(
  entry: ContextMenuCommand,
  scope: ContextScope | undefined,
): FolderMenuAction | null {
  const folder = scope?.folder;
  if (scope == null || folder == null) return null;
  if (entry.id.startsWith("user:")) {
    return { kind: "userCommand", id: entry.id.slice("user:".length), scope };
  }
  switch (entry.id) {
    case "file.clipboard_paste":
      return { kind: "paste", destination: { pane: folder.pane, tab: folder.tab, path: folder.path } };
    case "file.mkdir":
    case "file.create":
      return { kind: "name", id: entry.id, token: scope.token };
    case "nav.refresh":
      return { kind: "execute", id: "nav.refresh" };
    case "hotlist.add":
      return { kind: "execute", id: "hotlist.add", args: { folder_context: scope.token } };
    case "view.sort":
      return entry.args == null ? null : { kind: "execute", id: "view.sort", args: entry.args };
    case "file.properties":
      return { kind: "properties", folder };
    case "file.system_menu":
      return { kind: "systemMenu", folder };
    case "vcs.git.commit":
    case "vcs.git.pull":
    case "vcs.git.push":
    case "vcs.git.log":
    case "vcs.svn.commit":
    case "vcs.svn.update":
    case "vcs.svn.log":
      return { kind: "execute", id: entry.id, args: { scope } };
    default:
      return null;
  }
}

interface FolderMenuActivationDependencies {
  close: () => void;
  isCurrent: (identity: Pick<FolderContextMenuIntent, "side" | "tab">) => boolean;
  /** `select.context_validate` for the captured token; false when stale. */
  validate: (intent: FolderContextMenuIntent) => Promise<boolean>;
  perform: (action: FolderMenuAction) => Promise<void>;
}

/** Validate the captured folder, close, then perform — never for a disabled entry. */
export async function activateFolderContextMenuCommand(
  intent: FolderContextMenuIntent,
  entry: ContextMenuCommand,
  dependencies: FolderMenuActivationDependencies,
): Promise<boolean> {
  if (entry.disabledReason != null) return false;
  const action = folderMenuAction(entry, intent.scope);
  if (action == null) {
    dependencies.close();
    return false;
  }
  const valid = await dependencies.validate(intent);
  dependencies.close();
  if (!valid || !dependencies.isCurrent(intent)) return false;
  await dependencies.perform(action);
  return true;
}
