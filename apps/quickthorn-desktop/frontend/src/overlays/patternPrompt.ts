/**
 * Select / Deselect by pattern dialog decisions (`select.pattern` Num +,
 * `select.pattern_deselect` Num - — UX-02).
 *
 * Core takes `PatternArgs { pattern }` and matches it exactly like the quick
 * filter does (whole-name `*`/`?` glob, else case-insensitive substring). The
 * dialog prefills the last pattern used (else `*.*`) and keeps a short
 * most-recent-first history for this session — both commands share it, as
 * in Total Commander, so `Num -` offers what `Num +` just selected.
 */

const PATTERN_COMMANDS = new Set(["select.pattern", "select.pattern_deselect"]);

/**
 * True for the commands this dialog collects `PatternArgs` for. Lives here,
 * beside the dialog (like `requiresHotlistPicker` in `hotlist.ts`), so the
 * key layer never names a selection command.
 */
export function requiresPatternPrompt(id: string): boolean {
  return PATTERN_COMMANDS.has(id);
}

export const DEFAULT_PATTERN = "*.*";
export const PATTERN_HISTORY_LIMIT = 8;

let history: string[] = [];

/** Recent patterns, most recent first. */
export function patternHistory(): readonly string[] {
  return history;
}

/** The dialog's prefill: the last applied pattern, else `*.*`. */
export function initialPattern(): string {
  return history[0] ?? DEFAULT_PATTERN;
}

/** Remember an applied pattern (moved to the front, deduplicated, bounded). */
export function recordPattern(pattern: string): void {
  history = [pattern, ...history.filter((entry) => entry !== pattern)].slice(0, PATTERN_HISTORY_LIMIT);
}

/** Test seam: forget the session history. */
export function resetPatternHistory(): void {
  history = [];
}

/** Trim and validate a confirmed pattern; empty → null (do not dispatch). */
export function confirmedPatternArgs(raw: string): { pattern: string } | null {
  const pattern = raw.trim();
  return pattern.length === 0 ? null : { pattern };
}

/** Dialog title for a pattern command. */
export function patternPromptTitle(commandId: string): string {
  return commandId === "select.pattern_deselect" ? "Deselect by pattern" : "Select by pattern";
}
