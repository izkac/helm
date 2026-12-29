/**
 * The next steps behind the global Undo and Redo controls, projected from
 * `Query::Undo`'s bounded stack lists (newest first, capped by core). Pure, so
 * both surfaces — the activity band and the drawer footer — show the same text.
 */
import { displayPathText } from "../nativePath";
import type { UndoInfo, UndoStackEntry } from "../generated/api";
import { operationName } from "./activityRow";

/** How many entries a tooltip lists; the depth line counts the rest. */
export const STACK_SUMMARY_SHOWN = 5;

export type StackSide = "undo" | "redo";

export interface StackSummaryEntry {
  text: string;
  /** An entry that cannot run: undo stops there, or redo cannot reapply it. */
  blocked: boolean;
}

export interface StackSummaryView {
  /** `3 steps to undo`; null when that side of the stack is empty. */
  depth: string | null;
  entries: StackSummaryEntry[];
  /** `and 4 more` when the depth exceeds what is listed. */
  more: string | null;
}

const EMPTY: StackSummaryView = { depth: null, entries: [], more: null };

function entryText(entry: UndoStackEntry, side: StackSide): StackSummaryEntry {
  const name = operationName(entry.operation_label);
  if (entry.available) return { text: name, blocked: false };
  const reason = entry.reason?.trim();
  return { text: reason ? `${name} — can't ${side}: ${displayPathText(reason)}` : `${name} — can't ${side}`, blocked: true };
}

export function stackSummary(undo: UndoInfo | undefined, side: StackSide): StackSummaryView {
  const stack = (side === "undo" ? undo?.undo_stack : undo?.redo_stack) ?? [];
  const depth = (side === "undo" ? undo?.undo_depth : undo?.redo_depth) ?? stack.length;
  if (depth === 0) return EMPTY;
  const entries = stack.slice(0, STACK_SUMMARY_SHOWN).map(entry => entryText(entry, side));
  return {
    depth: `${depth} ${depth === 1 ? "step" : "steps"} to ${side}`,
    entries,
    more: depth > entries.length ? `and ${depth - entries.length} more` : null,
  };
}
