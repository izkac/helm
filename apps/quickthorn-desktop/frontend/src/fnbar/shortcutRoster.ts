/**
 * Pure model for the redesigned eight-action shortcut bar
 * (workspace-shell-redesign, desktop-discoverability spec: "Function-key bar
 * is a live, hideable, active-pane surface").
 *
 * `find.start` moves to the toolbar under this redesign, so the roster drops
 * from today's nine ids (`fnbar/fnBar.ts` `FN_BAR_COMMAND_IDS`) to eight. The
 * visible compact title comes from the typed `SHORTCUT_COMPACT_TITLES` map
 * below, keyed by command id; the full accessible title and key-cap must
 * come only from the live `Query::Commands` registry passed in, so a
 * rebound keymap moves the cap with no code change.
 *
 * `FunctionKeyBar.tsx` renders this projection; the fn-bar's own
 * `fnBar.ts` model stays in place for the pre-existing help/overlay tests
 * that still assert its ids, and this module reuses its `fnBarButtonTestId`
 * so the bar's `data-testid` hooks (`fnbar-view-open`, …) stay stable across
 * the roster change.
 */
import type { CommandInfo } from "../generated/api";

/** Target eight-id roster (desktop-discoverability spec) — find.start relocates to the toolbar. */
export const SHORTCUT_ROSTER_COMMAND_IDS = [
  "view.open",
  "file.edit",
  "file.copy",
  "file.move",
  "file.mkdir",
  "file.trash",
  "shell.open_terminal",
  "palette.open",
] as const;

export type ShortcutRosterCommandId = (typeof SHORTCUT_ROSTER_COMMAND_IDS)[number];

/**
 * The one destructive roster id: the only cap the reference draws in the
 * danger colour rather than the action colour — one constant so the projector
 * and `FunctionKeyBar.tsx` cannot drift apart on which id that is.
 */
export const SHORTCUT_DESTRUCTIVE_COMMAND_ID = "file.trash";

/** Typed compact presentation titles, keyed by command id (desktop-discoverability spec). */
export const SHORTCUT_COMPACT_TITLES: Record<ShortcutRosterCommandId, string> = {
  "view.open": "View",
  "file.edit": "Edit",
  "file.copy": "Copy",
  "file.move": "Move",
  "file.mkdir": "New folder",
  "file.trash": "Delete",
  "shell.open_terminal": "Terminal",
  "palette.open": "Commands",
};

export interface ShortcutButton {
  id: string;
  /** Short label from SHORTCUT_COMPACT_TITLES — never the live registry title. */
  compactTitle: string;
  /** Full live registry title, for the accessible name / tooltip. */
  fullTitle: string;
  /** Live key-cap from the current keymap; "" when unbound. */
  keyCap: string;
}

/**
 * The cap a roster button paints, chosen from the command's live bindings.
 *
 * A bare function key wins (UX-20): this is a function-key bar in the Total
 * Commander sense, and `CommandInfo.bindings` arrives sorted lexicographically,
 * so `file.trash` (bound to both F8 and Delete) used to paint "Delete" beside
 * the label "Delete". Without a function key the first real binding is shown
 * ("Ctrl+P" for Commands); unbound is "" — never a painted key that disagrees
 * with the live keymap.
 */
export function rosterKeyCap(bindings: readonly string[]): string {
  return bindings.find((binding) => /^F([1-9]|1[0-2])$/.test(binding)) ?? bindings[0] ?? "";
}

/** Project the eight-id roster: compact title from the typed map, rest from the live registry. */
export function shortcutRosterButtons(
  commands: readonly CommandInfo[],
): ShortcutButton[] {
  const byId = new Map(commands.map((command) => [command.id, command]));
  return SHORTCUT_ROSTER_COMMAND_IDS.map((id) => {
    const info = byId.get(id);
    return {
      id,
      compactTitle: SHORTCUT_COMPACT_TITLES[id],
      fullTitle: info?.title ?? id,
      keyCap: rosterKeyCap(info?.bindings ?? []),
    };
  });
}

/**
 * The roster ids core refuses on a Network or Server route.
 *
 * Core is the authority — `CoreError::NotFileRoute` is what actually stops
 * these — but a shortcut bar that still draws them as enabled teaches the
 * wrong thing and costs a round trip to find out. These are the file-mutation
 * and file-content commands; navigation, search and the palette stay live.
 */
export const CATALOGUE_UNAVAILABLE_COMMAND_IDS: readonly ShortcutRosterCommandId[] = [
  "view.open",
  "file.edit",
  "file.copy",
  "file.move",
  "file.mkdir",
  "file.trash",
];

/** Why the bar shows them disabled, in the words the route justifies. */
export function catalogueRouteUnavailableReason(routeKind: "network" | "server"): string {
  return routeKind === "server"
    ? "Not available on a server's share list"
    : "Not available on a network location list";
}

/** The roster ids core refuses on a Trash route. */
export const TRASH_UNAVAILABLE_COMMAND_IDS: readonly ShortcutRosterCommandId[] = [
  "view.open",
  "file.edit",
  "file.copy",
  "file.mkdir",
  "shell.open_terminal",
];

/** Route-specific reason for disabled buttons on a Trash route. */
export function trashRouteUnavailableReason(_id: string): string {
  return "Not available in Trash";
}

/**
 * Project the shortcut bar for a route. On a File/Network/Server route this is
 * the exact eight-id roster; on a Trash route, F6 shows "Restore to other" and
 * F8 becomes "Delete perm." (`trash.purge`, same permanent delete as Shift+F8 /
 * Shift+Delete, always asking for confirmation).
 */
export function shortcutRosterButtonsForRoute(
  commands: readonly CommandInfo[],
  routeKind?: "file" | "git_revision" | "network" | "server" | "unavailable" | "trash",
): ShortcutButton[] {
  const base = shortcutRosterButtons(commands);
  if (routeKind !== "trash") return base;
  const out: ShortcutButton[] = [];
  for (const button of base) {
    if (button.id === "file.move") {
      out.push({
        ...button,
        compactTitle: "Restore to",
        fullTitle: "Restore to other pane",
      });
    } else if (button.id === "file.trash") {
      out.push({
        id: "trash.purge",
        compactTitle: "Delete perm.",
        fullTitle: "Delete permanently from Trash (F8 / Shift+Delete)",
        keyCap: button.keyCap,
      });
    } else {
      out.push(button);
    }
  }
  return out;
}
