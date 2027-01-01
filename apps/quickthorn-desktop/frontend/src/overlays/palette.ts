/**
 * Pure helpers for the command palette overlay — query/execute only.
 * Fuzzy ranking stays in core (`Query::Commands`); the shell only filters
 * what it cannot run and lifts recent / bound commands for an empty filter.
 */
import { query } from "../api";
import { isComparisonControl } from "./routing";
import { execute } from "../coreCommandGateway";
import type { CommandInfo, QueryResult } from "../generated/api";
import { formatBindingsForIntro } from "../intro/registry";
import { requiresInlineRename, requiresNamePrompt } from "../keys/namePrompt";

/** How many recently run commands the palette lifts to the top. */
export const PALETTE_RECENT_LIMIT = 8;

/** Most recent first; this app session only. */
let recentIds: string[] = [];

/** Remember a command the palette ran, most recent first. */
export function recordPaletteUse(id: string): void {
  recentIds = [id, ...recentIds.filter((known) => known !== id)].slice(0, PALETTE_RECENT_LIMIT);
}

/** Commands the palette ran this session, most recent first. */
export function recentPaletteIds(): readonly string[] {
  return recentIds;
}

/** Test seam: forget the session's recent commands. */
export function resetPaletteRecent(): void {
  recentIds = [];
}

/**
 * Whether running `command` from the palette can work (UX-16, K4). The
 * palette sends no arguments, so it hides frontend plumbing and commands
 * whose arguments only a caller can supply — unless the shell collects them
 * in its own prompt (inline rename, name / pack / pattern dialogs).
 */
export function paletteCanRun(command: CommandInfo): boolean {
  if (command.internal || isComparisonControl(command.id)) return false;
  if (!command.requires_arguments) return true;
  return requiresInlineRename(command.id) || requiresNamePrompt(command.id);
}

/**
 * Palette order. With no filter: recently run commands first (most recent
 * first), then bound commands, then the rest, each in core's order. A typed
 * filter keeps core's fuzzy rank — relevance beats habit once you search.
 */
export function rankPaletteCommands(
  commands: readonly CommandInfo[],
  filter: string,
  recent: readonly string[] = recentIds,
): CommandInfo[] {
  const runnable = commands.filter(paletteCanRun);
  if (filter.trim().length > 0) return runnable;
  const recentRank = (command: CommandInfo) => {
    const index = recent.indexOf(command.id);
    return index < 0 ? recent.length : index;
  };
  const tier = (command: CommandInfo) =>
    recent.includes(command.id) ? 0 : command.bindings.length > 0 ? 1 : 2;
  return runnable
    .map((command, order) => ({ command, order }))
    .sort(
      (a, b) =>
        tier(a.command) - tier(b.command) ||
        recentRank(a.command) - recentRank(b.command) ||
        a.order - b.order,
    )
    .map((entry) => entry.command);
}

/**
 * Every command core knows, those that need arguments included. Menus and
 * bars pick from it by id and supply the arguments themselves.
 */
export async function loadAllCommands(filter = ""): Promise<CommandInfo[]> {
  const trimmed = filter.trim();
  const result: QueryResult = await query({
    Commands: { query: trimmed.length === 0 ? null : trimmed },
  });
  if (!("Commands" in result)) {
    throw new Error(`expected a Commands result, got ${Object.keys(result)[0]}`);
  }
  return result.Commands;
}

/**
 * Load the (optionally filtered) command registry for the palette, minus
 * what it cannot run, in palette order ({@link rankPaletteCommands}).
 */
export async function loadPaletteCommands(filter: string): Promise<CommandInfo[]> {
  return rankPaletteCommands(await loadAllCommands(filter), filter);
}

/** Execute a palette-confirmed command through the normal shell path. */
export async function executePaletteCommand(id: string): Promise<void> {
  await execute(id);
}

/** Fallback rows jumped by PageUp / PageDown when layout metrics are absent. */
export const PALETTE_DEFAULT_PAGE_STEP = 8;

export interface PaletteTitleSegment {
  text: string;
  match: boolean;
}

export interface PaletteKeyNavOptions {
  pageStep: number;
  ctrlKey?: boolean;
  filterActive?: boolean;
}

/** Keep the highlight index inside `[0, count)` (or `0` when empty). */
export function clampPaletteIndex(index: number, count: number): number {
  if (count <= 0) return 0;
  if (index < 0) return 0;
  if (index >= count) return count - 1;
  return index;
}

/**
 * How many rows `PageUp` / `PageDown` should advance inside the scrollable
 * command list. Leaves one row of visual overlap when at least two rows fit
 * so paging never skips past a boundary row unnoticed.
 */
export function palettePageStep(
  viewportHeight: number,
  rowPitch: number,
  fallback: number = PALETTE_DEFAULT_PAGE_STEP,
): number {
  if (
    !Number.isFinite(viewportHeight) ||
    !Number.isFinite(rowPitch) ||
    viewportHeight <= 0 ||
    rowPitch <= 0
  ) {
    return Math.max(1, Math.floor(fallback));
  }
  const visibleRows = Math.floor(viewportHeight / rowPitch);
  return Math.max(1, visibleRows - 1);
}

/**
 * Compute the next highlighted index for a palette keyboard navigation key,
 * or `null` when the key should be left to the focused control (for example,
 * plain `Home`/`End` moving the caret inside a non-empty filter input).
 */
export function paletteKeyIndex(
  current: number,
  count: number,
  key: string,
  options: PaletteKeyNavOptions,
): number | null {
  const step = Math.max(1, Math.floor(options.pageStep));
  if (key === "ArrowDown" && !options.ctrlKey) {
    return clampPaletteIndex(current + 1, count);
  }
  if (key === "ArrowUp" && !options.ctrlKey) {
    return clampPaletteIndex(current - 1, count);
  }
  if (key === "PageDown" && !options.ctrlKey) {
    return clampPaletteIndex(current + step, count);
  }
  if (key === "PageUp" && !options.ctrlKey) {
    return clampPaletteIndex(current - step, count);
  }
  if (key === "Home") {
    if (options.filterActive && !options.ctrlKey) return null;
    return clampPaletteIndex(0, count);
  }
  if (key === "End") {
    if (options.filterActive && !options.ctrlKey) return null;
    return clampPaletteIndex(count - 1, count);
  }
  return null;
}

/**
 * Split a command title into matched and unmatched segments for the typed
 * filter. Prefers exact case-insensitive token substring matches; falls back
 * to a case-insensitive subsequence match for single-token fuzzy queries.
 */
export function highlightPaletteTitle(title: string, filter: string): PaletteTitleSegment[] {
  const trimmed = filter.trim();
  if (trimmed.length === 0 || title.length === 0) {
    return [{ text: title, match: false }];
  }
  const lower = title.toLowerCase();
  const tokens = trimmed.toLowerCase().split(/\s+/).filter(Boolean);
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
  if (hits.length === 0 && tokens.length === 1) {
    const token = tokens[0]!;
    let cursor = 0;
    const subseq: Array<[number, number]> = [];
    for (const ch of token) {
      const at = lower.indexOf(ch, cursor);
      if (at === -1) {
        subseq.length = 0;
        break;
      }
      subseq.push([at, at + 1]);
      cursor = at + 1;
    }
    hits.push(...subseq);
  }
  if (hits.length === 0) return [{ text: title, match: false }];

  hits.sort((left, right) => left[0] - right[0]);
  const merged: Array<[number, number]> = [];
  for (const [start, end] of hits) {
    const last = merged[merged.length - 1];
    if (last && start <= last[1]) {
      last[1] = Math.max(last[1], end);
    } else {
      merged.push([start, end]);
    }
  }
  const segments: PaletteTitleSegment[] = [];
  let cursor = 0;
  for (const [start, end] of merged) {
    if (start > cursor) segments.push({ text: title.slice(cursor, start), match: false });
    segments.push({ text: title.slice(start, end), match: true });
    cursor = end;
  }
  if (cursor < title.length) segments.push({ text: title.slice(cursor), match: false });
  return segments;
}

/** Concise count text for the palette header ("128 commands" or "4 of 128"). */
export function paletteCommandCountLabel(shown: number, total: number, filtered: boolean): string {
  if (filtered && total > 0) return `${shown} of ${total}`;
  return shown === 1 ? "1 command" : `${shown} commands`;
}

/** Binding label — same wording as the intro for unbound commands. */
export function formatPaletteBindings(bindings: readonly string[]): string {
  return formatBindingsForIntro(bindings);
}
