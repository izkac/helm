/**
 * The tab strip's right-click menu (UX-31): Lock/Unlock, Duplicate, Close,
 * Close Other Tabs and Reopen Closed Tab.
 *
 * Pure projection: titles and shortcut hints come from the live registry
 * (`Query::Commands`), availability from the tab's core snapshot. Core is the
 * authority on every refusal (a locked or last tab will not close); the menu
 * only avoids offering an action core would refuse.
 *
 * Duplicate is `tab.new` addressed at this tab — core's `tab.new` opens a new
 * tab at the active tab's location, so the shell activates the tab first.
 */
import type { CommandInfo, TabSnapshot } from "../generated/api";
import { formatContextMenuShortcut, type ContextMenuEntry } from "../context-menu/contextMenuModel";

export const TAB_MENU_COMMAND_IDS = [
  "tab.lock_toggle",
  "tab.new",
  "tab.close",
  "tab.close_others",
  "tab.reopen_closed",
] as const;

export type TabMenuCommandId = (typeof TAB_MENU_COMMAND_IDS)[number];

export function tabMenuTestId(id: string): string {
  return `tab-menu-${id.replace(/[._]/g, "-")}`;
}

export function tabContextMenuEntries(
  tab: Pick<TabSnapshot, "tab" | "locked">,
  context: { tabCount: number; active: boolean },
  commands: readonly CommandInfo[],
): ContextMenuEntry[] {
  const byId = new Map(commands.map((command) => [command.id, command]));
  const shortcut = (id: string) => formatContextMenuShortcut(byId.get(id)?.bindings ?? []);
  const only = context.tabCount <= 1;
  const entry = (id: TabMenuCommandId, title: string, options: { shortcut?: string; disabledReason?: string } = {}) => ({
    kind: "command" as const,
    id,
    title,
    shortcut: options.shortcut ?? shortcut(id),
    testId: tabMenuTestId(id),
    args: { tab: tab.tab },
    ...(options.disabledReason ? { disabledReason: options.disabledReason } : {}),
  });
  return [
    entry("tab.lock_toggle", tab.locked ? "Unlock Tab" : "Lock Tab"),
    // `tab.new`'s chord duplicates the ACTIVE tab, so its hint is only true here.
    entry("tab.new", "Duplicate Tab", { shortcut: context.active ? shortcut("tab.new") : "" }),
    { kind: "separator", testId: "tab-menu-separator-close" },
    entry("tab.close", "Close Tab", {
      shortcut: context.active ? shortcut("tab.close") : "",
      disabledReason: tab.locked
        ? "Locked — unlock it to close"
        : only
          ? "The last tab in this pane stays open"
          : undefined,
    }),
    entry("tab.close_others", "Close Other Tabs", {
      shortcut: context.active ? shortcut("tab.close_others") : "",
      disabledReason: only ? "No other tabs in this pane" : undefined,
    }),
    { kind: "separator", testId: "tab-menu-separator-reopen" },
    entry("tab.reopen_closed", byId.get("tab.reopen_closed")?.title ?? "Reopen Closed Tab"),
  ];
}
