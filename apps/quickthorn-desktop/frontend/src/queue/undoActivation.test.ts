import { expect, it, vi } from "vitest";
import type { UndoState } from "../generated/api";
import { suppressUnavailableUndo } from "./activityRow";

it.each(["Unavailable", "Busy", "Empty"] satisfies UndoState[])("phase5 %s Undo is consumed before dispatch and explains core status", async state => {
  const explain = vi.fn(); const execute = vi.fn();
  const query = vi.fn().mockResolvedValue({ Undo: { state, disabled_reason: "Restore this item from the Recycle Bin" } });
  if (!await suppressUnavailableUndo("file.undo", query, explain)) execute();
  expect(query).toHaveBeenCalledWith("Undo");
  expect(execute).not.toHaveBeenCalled(); expect(explain).toHaveBeenCalledWith("Restore this item from the Recycle Bin");
});
it("phase5 ready Undo and unrelated commands keep their ordinary route", async () => {
  const explain = vi.fn(); const query = vi.fn().mockResolvedValue({ Undo: { state: "Ready" } });
  expect(await suppressUnavailableUndo("file.undo", query, explain)).toBe(false);
  expect(explain).not.toHaveBeenCalled(); query.mockClear();
  expect(await suppressUnavailableUndo("cursor.down", query, explain)).toBe(false);
  expect(query).not.toHaveBeenCalled();
});
it("phase5 a failed status query refuses activation with a short explanation", async () => {
  const explain = vi.fn();
  expect(await suppressUnavailableUndo("file.undo", vi.fn().mockRejectedValue(new Error("IPC failed")), explain)).toBe(true);
  expect(explain).toHaveBeenCalledWith("Undo status is unavailable; try again");
});
