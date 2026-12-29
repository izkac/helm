/**
 * Pure model for the toolbar Settings popover (workspace-settings-menu-redesign).
 *
 * Replaces the three-command roster (`Open Settings`, `Keyboard Help`,
 * `Cycle Theme`) with grouped routed actions plus explicit theme choices.
 * `ui.theme_cycle` stays in the command catalogue; it is no longer a row
 * here. Titles and shortcut hints come from the live registry. Absent
 * commands are omitted; a missing title is never replaced with the raw id.
 */
import type { CommandInfo } from "../generated/api";
import type { PhosphorIconName } from "../icons/phosphor";

/** Routed command actions, in pictured order. Theme-cycle is intentionally absent. */
export const TOOLBAR_MENU_ACTION_IDS = ["ui.settings_open", "ui.help_open"] as const;

export type ToolbarMenuActionId = (typeof TOOLBAR_MENU_ACTION_IDS)[number];

/** Kept callable through the palette and any existing binding; not a popover row. */
export const THEME_CYCLE_COMMAND_ID = "ui.theme_cycle";

export const MORE_APPEARANCE_ACTION_ID = "settings.appearance";
export const MORE_APPEARANCE_LABEL = "More appearance settings";

const ACTION_ICONS: Record<ToolbarMenuActionId, PhosphorIconName> = {
  "ui.settings_open": "gear",
  "ui.help_open": "keyboard",
};

export interface ToolbarMenuAction {
  id: ToolbarMenuActionId;
  /** Live registry title — never a hardcoded label or a raw id fallback. */
  title: string;
  /** First live binding, or null when the command is unbound. */
  binding: string | null;
  icon: PhosphorIconName;
}

export const TOOLBAR_MENU_TEST_ID = "toolbar-menu";
export const TOOLBAR_POPOVER_TEST_ID = "toolbar-settings-popover";
export const TOOLBAR_THEME_LIST_TEST_ID = "toolbar-theme-list";
export const MORE_APPEARANCE_TEST_ID = "toolbar-menu-more-appearance";

/** Stable test hook for a routed action: `ui.settings_open` → `toolbar-menu-ui-settings-open`. */
export function toolbarMenuItemTestId(id: string): string {
  return `${TOOLBAR_MENU_TEST_ID}-${id.replace(/[._]/g, "-")}`;
}

export function toolbarThemeOptionTestId(id: string): string {
  return `toolbar-theme-${id}`;
}

/**
 * Project the ordered action roster onto the live command registry.
 *
 * Absent commands are omitted. Unbound commands keep their title and drop
 * the shortcut hint. A registered command without a title is omitted rather
 * than showing its id as product copy.
 */
export function toolbarMenuActions(commands: readonly CommandInfo[]): ToolbarMenuAction[] {
  const byId = new Map(commands.map((command) => [command.id, command]));
  const actions: ToolbarMenuAction[] = [];
  for (const id of TOOLBAR_MENU_ACTION_IDS) {
    const command = byId.get(id);
    const title = command?.title?.trim() ?? "";
    if (!command || title.length === 0) continue;
    actions.push({
      id,
      title,
      binding: command.bindings[0] ?? null,
      icon: ACTION_ICONS[id],
    });
  }
  return actions;
}

/** Same projector; name kept for the toolbar overlay-access source pin. */
export const toolbarMenuItems = toolbarMenuActions;
