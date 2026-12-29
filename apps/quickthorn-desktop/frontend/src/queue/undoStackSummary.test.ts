// multi-step-undo-and-redo 3.2: the Undo and Redo controls show the next
// steps from `Query::Undo`'s bounded stack lists, with blocked entries named
// with their reason and the full depth.
import { describe, expect, it } from "vitest";

import type { UndoInfo, UndoStackEntry } from "../generated/api";
import { STACK_SUMMARY_SHOWN, stackSummary } from "./undoStackSummary";

const entry = (source_job_id: number, operation_label: string, reason?: string): UndoStackEntry =>
  reason === undefined ? { source_job_id, operation_label, available: true } : { source_job_id, operation_label, available: false, reason };

const undoStack = [
  entry(12, "rename"),
  entry(11, "copy"),
  entry(10, "move", "The moved file changed since"),
  entry(9, "mkdir"),
  entry(8, "pack"),
  entry(7, "trash"),
  entry(6, "create"),
];
const redoStack: UndoStackEntry[] = [
  entry(14, "multi-rename"),
  { source_job_id: 13, operation_label: "delete", available: false, reason: null },
];

const info: UndoInfo = {
  state: "Ready",
  operation_label: "rename",
  undo_depth: 9,
  undo_stack: undoStack,
  redo_state: "Ready",
  redo_depth: redoStack.length,
  redo_stack: redoStack,
};

describe("undo stack summary", () => {
  it("lists the top undo entries, newest first, with the full depth", () => {
    const view = stackSummary(info, "undo");
    expect(view.depth).toBe(`${info.undo_depth} steps to undo`);
    const shown = undoStack.slice(0, STACK_SUMMARY_SHOWN);
    expect(view.entries.map(item => item.blocked)).toEqual(shown.map(item => !item.available));
    expect(view.entries[0]!.text).toBe("Rename");
    expect(view.entries[1]!.text).toBe("Copy");
    expect(view.entries[2]!.text).toBe(`Move — can't undo: ${undoStack[2]!.reason}`);
    expect(view.more).toBe(`and ${info.undo_depth! - shown.length} more`);
  });

  it("lists the redo side from the redo fields, naming a blocked entry without a reason", () => {
    const view = stackSummary(info, "redo");
    expect(view.depth).toBe(`${redoStack.length} steps to redo`);
    expect(view.entries.map(item => item.text)).toEqual(["Multi-rename", "Delete — can't redo"]);
    expect(view.entries.map(item => item.blocked)).toEqual([false, true]);
    expect(view.more).toBeNull();
  });

  it("counts one step in the singular and falls back to the list length without a depth", () => {
    const one: UndoInfo = { state: "Ready", undo_stack: [entry(3, "copy")] };
    expect(stackSummary(one, "undo").depth).toBe("1 step to undo");
  });

  it("shows nothing for an empty stack, an older payload, or before the first query", () => {
    for (const empty of [undefined, { state: "Empty" } as UndoInfo, { ...info, redo_depth: 0, redo_stack: [] }]) {
      expect(stackSummary(empty, "redo")).toEqual({ depth: null, entries: [], more: null });
    }
  });
});
