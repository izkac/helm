// multi-step-undo-and-redo 3.2: Redo is the second half of the one global
// undo action. It shares Undo's presentation rules (enabled only when core
// says Ready, otherwise core's own reason) and its activation guard, and it
// dispatches the real `file.redo` exactly once.
import { describe, expect, it, vi } from "vitest";

import type { Command, JobInfo, Query, QueryResult, UndoInfo, UndoState } from "../generated/api";
import { canActivateRedo, redoPresentation, suppressUnavailableUndo, undoPresentation } from "./activityRow";
import { createQueueStore } from "./store";

const redo = (redo_state: UndoState | undefined, partial: Partial<UndoInfo> = {}): UndoInfo => ({
  state: "Empty",
  ...(redo_state === undefined ? {} : { redo_state }),
  ...partial,
});

describe("redo presentation", () => {
  it("keeps the pre-query state distinct from an empty redo stack", () => {
    expect(redoPresentation(undefined)).toEqual({ enabled: false, explanation: "Redo status loading" });
  });

  it("names the ready operation and the shortcut", () => {
    expect(redoPresentation(redo("Ready", { redo_operation_label: "rename", redo_source_job_id: 9 })))
      .toEqual({ enabled: true, explanation: "Redo Rename (Ctrl+Y)" });
  });

  it("reads the redo fields, never the undo ones", () => {
    const info = redo("Empty", { state: "Ready", operation_label: "copy", disabled_reason: "undo reason" });
    expect(undoPresentation(info).enabled).toBe(true);
    expect(redoPresentation(info)).toEqual({ enabled: false, explanation: "Nothing to redo" });
  });

  it.each([
    ["Empty", "Nothing has been undone"],
    ["Busy", "Wait for current file work to finish"],
    ["Unavailable", "The renamed file changed since the undo"],
  ] satisfies [UndoState, string][])("uses core's reason for %s", (state, reason) => {
    expect(redoPresentation(redo(state, { redo_disabled_reason: reason }))).toEqual({ enabled: false, explanation: reason });
  });

  it.each([
    ["Empty", "Nothing to redo"],
    ["Busy", "Wait for file work to finish before redoing"],
    ["Unavailable", "This action cannot be redone"],
  ] satisfies [UndoState, string][])("explains %s without a core reason", (state, text) => {
    expect(redoPresentation(redo(state))).toEqual({ enabled: false, explanation: text });
  });

  it("treats an older payload without redo fields as nothing to redo", () => {
    expect(redoPresentation(redo(undefined))).toEqual({ enabled: false, explanation: "Nothing to redo" });
  });

  it("activates only the authoritative Ready redo state", () => {
    expect(canActivateRedo(undefined)).toBe(false);
    for (const state of ["Empty", "Busy", "Unavailable"] as const) expect(canActivateRedo(redo(state))).toBe(false);
    expect(canActivateRedo(redo(undefined, { state: "Ready" }))).toBe(false);
    expect(canActivateRedo(redo("Ready"))).toBe(true);
  });
});

describe("redo from a resolved chord", () => {
  it.each(["Unavailable", "Busy", "Empty"] satisfies UndoState[])("%s redo is consumed before dispatch with core's reason", async (state) => {
    const explain = vi.fn();
    const query = vi.fn().mockResolvedValue({ Undo: redo(state, { state: "Ready", redo_disabled_reason: "Wait for the copy" }) });
    expect(await suppressUnavailableUndo("file.redo", query, explain)).toBe(true);
    expect(query).toHaveBeenCalledWith("Undo");
    expect(explain).toHaveBeenCalledWith("Wait for the copy");
  });

  it("lets a Ready redo through even when undo is not ready", async () => {
    const explain = vi.fn();
    const query = vi.fn().mockResolvedValue({ Undo: redo("Ready", { state: "Unavailable" }) });
    expect(await suppressUnavailableUndo("file.redo", query, explain)).toBe(false);
    expect(explain).not.toHaveBeenCalled();
  });

  it("refuses when the status query fails", async () => {
    const explain = vi.fn();
    expect(await suppressUnavailableUndo("file.redo", vi.fn().mockRejectedValue(new Error("IPC")), explain)).toBe(true);
    expect(explain).toHaveBeenCalledWith("Redo status is unavailable; try again");
  });
});

describe("queue store redo", () => {
  it("dispatches file.redo once when Ready, then refreshes jobs and undo status", async () => {
    const sent: Command[] = [];
    let after = false;
    const reapplied: JobInfo = { id: 31, verb: "redo", state: "Running", generation: 1, failure_count: 0, skipped: 0,
      progress: { items_done: 0, items_total: 1, bytes_done: 0, bytes_total: 0 }, parked_on: null, awaiting_resume: false };
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (q === "Undo") return { Undo: after ? redo("Empty", { state: "Ready" }) : redo("Ready", { redo_operation_label: "move" }) };
        if (q === "Jobs") return { Jobs: after ? [reapplied] : [] };
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
      dispatch: async (command) => { sent.push(command); after = true; return null; },
    });
    await store.refreshUndo();
    expect(await store.runRedo()).toBe(true);
    expect(sent).toEqual([{ Execute: { id: "file.redo" } }]);
    expect(store.jobs().map(job => job.id)).toEqual([reapplied.id]);
    expect(store.undo()?.redo_state).toBe("Empty");
  });

  it.each(["Empty", "Busy", "Unavailable", undefined] as const)("redo state %s dispatches nothing, even with undo Ready", async (state) => {
    const dispatch = vi.fn(async () => null);
    const store = createQueueStore({ query: async () => ({ Undo: redo(state, { state: "Ready" }) }), dispatch });
    await store.refreshUndo();
    expect(await store.runRedo()).toBe(false);
    expect(dispatch).not.toHaveBeenCalled();
  });
});
