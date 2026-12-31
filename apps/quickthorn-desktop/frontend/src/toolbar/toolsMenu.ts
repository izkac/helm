/**
 * Pure model and viewport clamping for the Files and Tools popovers.
 *
 * Groups space-usage actions and dual-pane compare/batch tools under one
 * toolbar dropdown so more tools can be added over time without crowding the
 * single-row toolbar. Titles and shortcut hints come from the live command
 * registry; absent commands are omitted.
 */
import type { CommandInfo } from "../generated/api";
import type { PhosphorIconName } from "../icons/phosphor";
import {
  SETTINGS_POPOVER_GAP_PX,
  SETTINGS_POPOVER_INSET_PX,
  type Rect,
  type SettingsPopoverBounds,
  type ViewportSize,
} from "./settingsMenuGeometry";

export const TOOLS_POPOVER_WIDTH_PX = 384;

export const TOOLBAR_TOOLS_TEST_ID = "toolbar-tools-menu";
export const TOOLBAR_TOOLS_POPOVER_TEST_ID = "toolbar-tools-popover";

export const TOOLBAR_TOOLS_ACTION_IDS = [
  "managed.storage",
  "managed.view",
  "select.calculate_all_dir_sizes",
  "select.clear_dir_sizes",
  "panel.compare_dirs",
  "compare.files",
  "sync.start",
  "file.multi_rename.preview",
  "clipboard.clear",
] as const;

export type ToolbarToolsActionId = (typeof TOOLBAR_TOOLS_ACTION_IDS)[number];

interface ToolSpec {
  id: ToolbarToolsActionId | FileActionId;
  icon: PhosphorIconName;
}

const FILE_GROUPS = [
  { heading: "Create", items: [
    { id: "file.create", icon: "file" },
    { id: "file.mkdir", icon: "folderPlus" },
    { id: "file.create_link", icon: "symlink" },
  ] },
  { heading: "Archives", items: [
    { id: "file.pack", icon: "provArchive" },
    { id: "file.unpack", icon: "dirOpen" },
    { id: "file.archive_test", icon: "checkCircle" },
  ] },
  { heading: "Organize", items: [
    { id: "file.copy", icon: "copy" },
    { id: "file.move", icon: "arrowRight" },
    { id: "file.rename", icon: "file" },
    { id: "file.multi_rename.preview", icon: "wrench" },
    { id: "file.trash", icon: "close" },
  ] },
  { heading: "Inspect", items: [
    { id: "compare.files", icon: "columns" },
    { id: "file.change_attributes", icon: "gear" },
    { id: "file.properties", icon: "info" },
  ] },
] as const;

type FileActionId = (typeof FILE_GROUPS)[number]["items"][number]["id"];

const TOOL_GROUPS: ReadonlyArray<{ heading: string; items: readonly ToolSpec[] }> = [
  {
    heading: "Space usage",
    items: [
      { id: "managed.storage", icon: "dir" },
      { id: "managed.view", icon: "dir" },
      { id: "select.calculate_all_dir_sizes", icon: "squaresFour" },
      { id: "select.clear_dir_sizes", icon: "close" },
    ],
  },
  {
    heading: "Compare & batch",
    items: [
      { id: "panel.compare_dirs", icon: "columns" },
      { id: "compare.files", icon: "file" },
      { id: "sync.start", icon: "dirOpen" },
      { id: "file.multi_rename.preview", icon: "wrench" },
    ],
  },
  {
    heading: "Privacy",
    items: [{ id: "clipboard.clear", icon: "close" }],
  },
];

/** Desktop-only Tools entries for the changes overlays. */
export const GIT_CHANGES_TOOL_ID = "vcs.git_changes";
export const SVN_CHANGES_TOOL_ID = "vcs.svn_changes";

export interface ToolbarToolsAction {
  id: ToolSpec["id"] | "new-junction" | typeof GIT_CHANGES_TOOL_ID | typeof SVN_CHANGES_TOOL_ID;
  title: string;
  binding: string | null;
  icon: PhosphorIconName;
  badge?: string;
}

export interface ToolbarToolsGroup {
  heading: string;
  actions: ToolbarToolsAction[];
}

export function toolbarToolsItemTestId(id: string): string {
  return `${TOOLBAR_TOOLS_TEST_ID}-${id.replace(/[._]/g, "-")}`;
}

/**
 * Project the grouped Tools roster onto the live command registry.
 * Absent or untitled commands are omitted; empty groups are dropped.
 */
export function toolbarToolsGroups(commands: readonly CommandInfo[]): ToolbarToolsGroup[] {
  return projectGroups(commands, TOOL_GROUPS);
}

export function toolbarFilesGroups(commands: readonly CommandInfo[], junction: boolean): ToolbarToolsGroup[] {
  return projectGroups(commands, FILE_GROUPS, junction);
}

function projectGroups(commands: readonly CommandInfo[], roster: typeof TOOL_GROUPS, junction = false): ToolbarToolsGroup[] {
  const byId = new Map(commands.map((command) => [command.id, command]));
  const groups: ToolbarToolsGroup[] = [];
  for (const group of roster) {
    const actions: ToolbarToolsAction[] = [];
    for (const spec of group.items) {
      const command = byId.get(spec.id);
      const title = command?.title?.trim() ?? "";
      if (!command || title.length === 0) continue;
      actions.push({
        id: spec.id,
        title,
        binding: command.bindings[0] ?? null,
        icon: spec.icon,
      });
      if (junction && spec.id === "file.create_link") {
        actions.push({ id: "new-junction", title: "New junction…", binding: null, icon: "symlink" });
      }
    }
    if (actions.length > 0) {
      groups.push({ heading: group.heading, actions });
    }
  }
  return groups;
}

/** Attach a cached reclaimable-count badge to the Managed Folders entry without scanning. */
export function withManagedBadge(
  groups: readonly ToolbarToolsGroup[],
  reclaimableCount: number,
): readonly ToolbarToolsGroup[] {
  if (reclaimableCount <= 0) return groups;
  const badge = `${reclaimableCount} to review`;
  return groups.map((group) => ({
    ...group,
    actions: group.actions.map((action) =>
      action.id === "managed.view" ? { ...action, badge } : action,
    ),
  }));
}

/** Add a Version control group for the enabled providers. */
export function withVcsChanges(
  groups: readonly ToolbarToolsGroup[],
  gitEnabled: boolean,
  svnEnabled: boolean,
): readonly ToolbarToolsGroup[] {
  const actions: ToolbarToolsAction[] = [];
  if (gitEnabled) {
    actions.push({ id: GIT_CHANGES_TOOL_ID, title: "Git Changes", binding: null, icon: "gitBranch" });
  }
  if (svnEnabled) {
    actions.push({ id: SVN_CHANGES_TOOL_ID, title: "SVN Changes", binding: null, icon: "gitBranch" });
  }
  return actions.length ? [...groups, { heading: "Version control", actions }] : groups;
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), Math.max(min, max));
}

/**
 * Left-aligned clamping for the Tools popover (aligned with the Tools trigger's
 * left edge and clamped inside the viewport with the shared inset/gap).
 */
export function clampToolsPopoverBounds({
  trigger,
  viewport,
  preferredWidth = TOOLS_POPOVER_WIDTH_PX,
  inset = SETTINGS_POPOVER_INSET_PX,
  gap = SETTINGS_POPOVER_GAP_PX,
}: {
  trigger: Rect;
  viewport: ViewportSize;
  preferredWidth?: number;
  inset?: number;
  gap?: number;
}): SettingsPopoverBounds {
  const availableWidth = Math.max(0, viewport.width - inset * 2);
  const width = Math.min(preferredWidth, availableWidth);
  const left = clamp(trigger.left, inset, viewport.width - inset - width);
  const top = clamp(trigger.bottom + gap, inset, viewport.height - inset);
  const maxHeight = Math.max(0, viewport.height - inset - top);
  return { left, top, width, maxHeight };
}
