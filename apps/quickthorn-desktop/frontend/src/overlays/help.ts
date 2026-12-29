/**
 * Pure projection, filters and copy for the Keyboard Help reference
 * (workspace-keyboard-help-redesign).
 *
 * The source is always the complete live `Query::Commands { query: null }`
 * result — this module never keeps a second, hand-authored command
 * catalogue, and it never renames what core registered. Everything here is
 * *presentation*: which fixed group a registered category is shown under,
 * which rows survive the three intersecting filters, and how many commands
 * each group would show if it were selected.
 *
 * # Fixed groups, stable order
 *
 * `HELP_CATEGORIES` is the navigation, in the order it is always drawn.
 * Selecting a group never promotes it — the list is a constant, not a
 * ranking. Registered categories map onto it (`File` → Files, `Panel` →
 * Panes, `Cursor`/`Selection` → Selection, `Tabs`/`History` → Tabs &
 * history, `Hotlist` → Locations, `Palette`/`Ui` → Interface); a category
 * this build has never heard of still reaches the user through a labelled
 * fallback group under All commands rather than disappearing.
 *
 * `connections.*` is the one per-id override: core files those commands
 * under `Navigation`, but a user looking for "connect to a server" looks
 * under Locations. The override is applied before filtering and counting so
 * a command is counted exactly once, and the raw category stays visible in
 * that row's details.
 *
 * # Counting
 *
 * Every group's count is taken after the search and the Without shortcuts
 * checkbox and *before* the selected group narrows the list — otherwise
 * picking Panes would report "Files (0)" and hide where the rest went.
 */
import type { CommandInfo, Query } from "../generated/api";
import type { PhosphorIconName } from "../icons/phosphor";
import { bindingDescription, commandBindingDetails, favoriteBindings } from "./favoriteBindings";

export type HelpCategoryId =
  | "all"
  | "files"
  | "navigation"
  | "panes"
  | "selection"
  | "tabs-history"
  | "locations"
  | "interface";

export interface HelpCategory {
  id: HelpCategoryId;
  label: string;
  icon: PhosphorIconName;
}

/** The navigation, in the one order it is ever drawn. */
export const HELP_CATEGORIES: readonly HelpCategory[] = [
  { id: "all", label: "All commands", icon: "squaresFour" },
  { id: "files", label: "Files", icon: "file" },
  { id: "navigation", label: "Navigation", icon: "compass" },
  { id: "panes", label: "Panes", icon: "columns" },
  { id: "selection", label: "Selection", icon: "selection" },
  { id: "tabs-history", label: "Tabs & history", icon: "browsers" },
  { id: "locations", label: "Locations", icon: "dir" },
  { id: "interface", label: "Interface", icon: "gear" },
];

/** Registered `Category` → visible group. Unlisted values fall back. */
const SOURCE_CATEGORY_GROUP: Readonly<Record<string, HelpCategoryId>> = {
  File: "files",
  Navigation: "navigation",
  Panel: "panes",
  Cursor: "selection",
  Selection: "selection",
  Tabs: "tabs-history",
  History: "tabs-history",
  Hotlist: "locations",
  Palette: "interface",
  Ui: "interface",
};

/** Commands moved by stable id, before filtering and counting. */
const ID_PREFIX_OVERRIDES: readonly (readonly [string, HelpCategoryId])[] = [
  ["connections.", "locations"],
];

export const HELP_TITLE = "Keyboard Help";
export const HELP_SUBTITLE = "Find a shortcut for your next action.";
export const HELP_SEARCH_LABEL = "Search commands or shortcuts";
export const HELP_SEARCH_PLACEHOLDER = "Try copy, tabs, or Ctrl+U";
export const HELP_UNASSIGNED_LABEL = "Without shortcuts";
export const HELP_UNASSIGNED_HEADING = "Commands without shortcuts";
export const HELP_UNASSIGNED_HINT = "Assign shortcuts in Settings → Keymap.";
export const HELP_SEARCH_HEADING = "Search results";
export const HELP_NO_SHORTCUT = "No shortcut";
export const HELP_LOADING_COPY = "Loading shortcuts…";
export const HELP_ERROR_TITLE = "Could not load shortcuts";
export const HELP_ERROR_DETAIL = "Try again. Your file workspace is unchanged.";
export const HELP_ERROR_TECHNICAL = "Technical details";
export const HELP_RETRY = "Retry";
export const HELP_EMPTY_TITLE = "No commands available";
export const HELP_EMPTY_DETAIL = "Quickthorn returned an empty command list.";
export const HELP_RELOAD = "Reload commands";
export const HELP_NO_MATCH_TITLE = "No matching commands";
export const HELP_NO_MATCH_DETAIL =
  "Try an action name or a shortcut, such as copy or Ctrl+U.";
export const HELP_CLEAR_SEARCH = "Clear search";
export const HELP_RESET_FILTERS = "Reset filters";
export const HELP_CUSTOMIZE_ALL = "Customize shortcuts...";
export const HELP_CUSTOMIZE_ONE = "Customize this shortcut...";
export const HELP_ESC_HINT = "Esc to close";
export const HELP_DONE = "Done";
export const HELP_DETAILS_LABEL = "Details";
export const HELP_COMMAND_ID_LABEL = "Command ID";
export const HELP_CATEGORY_LABEL = "Category";

export interface HelpFilters {
  query: string;
  category: HelpCategoryId;
  unassignedOnly: boolean;
}

/** What a freshly opened Help always starts from. */
export function initialHelpFilters(): HelpFilters {
  return { query: "", category: "all", unassignedOnly: false };
}

export function helpFiltersAreInitial(filters: HelpFilters): boolean {
  return (
    filters.query.trim() === "" &&
    filters.category === "all" &&
    !filters.unassignedOnly
  );
}

/** True when something other than the query is narrowing the result. */
export function helpFiltersRestrictBeyondQuery(filters: HelpFilters): boolean {
  return filters.category !== "all" || filters.unassignedOnly;
}

export interface HelpTitleSegment {
  text: string;
  match: boolean;
}

export interface HelpCommandRow {
  id: string;
  title: string;
  description: string | null;
  /** Exactly what core registered — shown only inside details. */
  rawCategory: string;
  /** The fixed group this row is presented under. */
  groupId: HelpCategoryId | null;
  groupLabel: string;
  bindings: readonly string[];
  furtherBindings: readonly string[];
  unbound: boolean;
  testId: string;
  detailsTestId: string;
  /** Title split around the search tokens, for the matched-text emphasis. */
  titleSegments: readonly HelpTitleSegment[];
}

export interface HelpResultGroup {
  key: string;
  /** `null` for a flat result — a search, or one selected category. */
  label: string | null;
  rows: readonly HelpCommandRow[];
}

export interface HelpProjection {
  heading: string;
  groups: readonly HelpResultGroup[];
  /** Total rows after every filter. */
  count: number;
  /** Per-group counts after search + unassigned, before category narrowing. */
  counts: Readonly<Record<HelpCategoryId, number>>;
  /** Search results name their group once, as secondary context. */
  showGroupContext: boolean;
}

/** A new full-registry request for each mounted Help dialog and each retry. */
export function helpCommandsQuery(): Query {
  return { Commands: { query: null } };
}

export function helpCommandRowTestId(id: string): string {
  return `help-command-${id.replace(/[._]/g, "-")}`;
}

export function helpDetailsTestId(id: string): string {
  return `help-details-${id.replace(/[._]/g, "-")}`;
}

export function helpCategoryTestId(id: HelpCategoryId): string {
  return `help-category-${id}`;
}

/** "94 commands" / "1 command" — never "0 commands" while loading. */
export function helpCountLabel(count: number): string {
  return count === 1 ? "1 command" : `${count} commands`;
}

/** `Ctrl + U` and `Ctrl+U` are the same live chord to a searcher. */
export function normalizeChordSpacing(value: string): string {
  return value.replace(/\s*\+\s*/g, "+");
}

/** The fixed group a command is presented under, or `null` when unknown. */
export function helpGroupForCommand(command: CommandInfo): HelpCategoryId | null {
  for (const [prefix, group] of ID_PREFIX_OVERRIDES) {
    if (command.id.startsWith(prefix)) return group;
  }
  return SOURCE_CATEGORY_GROUP[command.category] ?? null;
}

function groupLabel(id: HelpCategoryId | null, rawCategory: string): string {
  if (id === null) return rawCategory;
  return HELP_CATEGORIES.find((category) => category.id === id)?.label ?? rawCategory;
}

function searchTokens(query: string): string[] {
  return normalizeChordSpacing(query)
    .trim()
    .toLocaleLowerCase()
    .split(/\s+/)
    .filter(Boolean);
}

function searchableFields(command: CommandInfo, visible: string): string[] {
  // The description carries the words a command is found under (command-registry spec).
  return [command.title, command.id, command.category, command.description ?? "", visible, ...command.bindings, ...favoriteBindings(command).map(bindingDescription)].map(
    (field) => normalizeChordSpacing(field).toLocaleLowerCase(),
  );
}

/** Split a title around every search token so the match can be emphasised. */
export function helpTitleSegments(
  title: string,
  tokens: readonly string[],
): HelpTitleSegment[] {
  const lower = title.toLocaleLowerCase();
  const hits: Array<[number, number]> = [];
  for (const token of tokens) {
    let from = 0;
    for (;;) {
      const at = lower.indexOf(token, from);
      if (at === -1) break;
      hits.push([at, at + token.length]);
      from = at + token.length;
    }
  }
  if (hits.length === 0) return [{ text: title, match: false }];
  hits.sort((left, right) => left[0] - right[0]);
  const merged: Array<[number, number]> = [];
  for (const [start, end] of hits) {
    const last = merged[merged.length - 1];
    if (last && start <= last[1]) last[1] = Math.max(last[1], end);
    else merged.push([start, end]);
  }
  const segments: HelpTitleSegment[] = [];
  let cursor = 0;
  for (const [start, end] of merged) {
    if (start > cursor) segments.push({ text: title.slice(cursor, start), match: false });
    segments.push({ text: title.slice(start, end), match: true });
    cursor = end;
  }
  if (cursor < title.length) segments.push({ text: title.slice(cursor), match: false });
  return segments;
}

function toRow(command: CommandInfo, tokens: readonly string[]): HelpCommandRow {
  const groupId = helpGroupForCommand(command);
  const targeted = favoriteBindings(command).sort((a, b) => a.chord < b.chord ? -1 : a.chord > b.chord ? 1 : 0);
  const plain = command.id === "hotlist.go" ? commandBindingDetails(command).filter(detail => detail.args == null).map(detail => detail.chord) : [...command.bindings];
  const bindings = [...plain, ...targeted.slice(0, 8).map(bindingDescription)];
  return {
    id: command.id,
    title: command.title,
    description: command.description ?? null,
    rawCategory: command.category,
    groupId,
    groupLabel: groupLabel(groupId, command.category),
    bindings,
    furtherBindings: targeted.slice(8).map(bindingDescription),
    unbound: bindings.length === 0,
    testId: helpCommandRowTestId(command.id),
    detailsTestId: helpDetailsTestId(command.id),
    titleSegments: helpTitleSegments(command.title, tokens),
  };
}

function emptyCounts(): Record<HelpCategoryId, number> {
  return {
    all: 0,
    files: 0,
    navigation: 0,
    panes: 0,
    selection: 0,
    "tabs-history": 0,
    locations: 0,
    interface: 0,
  };
}

/** The heading over the result column for the current filters. */
export function helpResultHeading(filters: HelpFilters): string {
  if (filters.query.trim() !== "") return HELP_SEARCH_HEADING;
  if (filters.category !== "all") {
    return HELP_CATEGORIES.find((category) => category.id === filters.category)?.label ??
      HELP_CATEGORIES[0]!.label;
  }
  return filters.unassignedOnly ? HELP_UNASSIGNED_HEADING : HELP_CATEGORIES[0]!.label;
}

/**
 * Project the complete live registry through the three intersecting filters.
 *
 * Deduplicates by stable id (a registry that repeats an id must still show
 * that command once), keeps registry order inside every group, and keeps the
 * fixed group order between them, with unknown categories appended in
 * first-seen order so they stay reachable under All commands.
 */
export function projectHelp(
  commands: readonly CommandInfo[],
  filters: HelpFilters,
): HelpProjection {
  const tokens = searchTokens(filters.query);
  const counts = emptyCounts();
  const seen = new Set<string>();
  const kept: HelpCommandRow[] = [];

  for (const command of commands) {
    if (seen.has(command.id)) continue;
    seen.add(command.id);
    const row = toRow(command, tokens);
    if (filters.unassignedOnly && !row.unbound) continue;
    const fields = searchableFields(command, row.groupLabel);
    if (!tokens.every((token) => fields.some((field) => field.includes(token)))) continue;
    counts.all += 1;
    if (row.groupId !== null) counts[row.groupId] += 1;
    kept.push(row);
  }

  const rows =
    filters.category === "all"
      ? kept
      : kept.filter((row) => row.groupId === filters.category);

  const flat = tokens.length > 0 || filters.category !== "all";
  const groups: HelpResultGroup[] = [];
  if (flat) {
    if (rows.length > 0) groups.push({ key: "results", label: null, rows });
  } else {
    for (const category of HELP_CATEGORIES) {
      if (category.id === "all") continue;
      const inGroup = rows.filter((row) => row.groupId === category.id);
      if (inGroup.length > 0) {
        groups.push({ key: category.id, label: category.label, rows: inGroup });
      }
    }
    const fallbacks = new Map<string, HelpCommandRow[]>();
    for (const row of rows) {
      if (row.groupId !== null) continue;
      const bucket = fallbacks.get(row.groupLabel);
      if (bucket) bucket.push(row);
      else fallbacks.set(row.groupLabel, [row]);
    }
    for (const [label, inGroup] of fallbacks) {
      groups.push({ key: `other-${label}`, label, rows: inGroup });
    }
  }

  return {
    heading: helpResultHeading(filters),
    groups,
    count: rows.length,
    counts,
    showGroupContext: tokens.length > 0,
  };
}
