import { describe, expect, it } from "vitest";

import type { UndoInfo, UndoState } from "../generated/api";
import { canActivateUndo, undoPresentation } from "./activityRow";

function info(state: UndoState, partial: Partial<UndoInfo> = {}): UndoInfo {
  return { state, ...partial };
}

describe("global activity row undo presentation", () => {
  it("keeps the pre-query state distinct from an empty undo slot", () => {
    expect(undoPresentation(undefined)).toEqual({
      enabled: false,
      explanation: "Undo status loading",
    });
  });

  it("names the ready operation and shortcut", () => {
    expect(
      undoPresentation(info("Ready", { operation_label: "copy", source_job_id: 7 })),
    ).toEqual({ enabled: true, explanation: "Undo Copy (Ctrl+Z)" });
  });

  it.each(
    [
      ["Empty", "Nothing has been completed yet"],
      ["Busy", "Wait for current file work to finish"],
      ["Unavailable", "Permanent delete cannot be undone"],
    ] satisfies [UndoState, string][],
  )("uses the core explanation for %s", (state, disabledReason) => {
    expect(
      undoPresentation(info(state, { disabled_reason: disabledReason })),
    ).toEqual({ enabled: false, explanation: disabledReason });
  });

  it("activates only the authoritative Ready state", () => {
    expect(canActivateUndo(undefined)).toBe(false);
    expect(canActivateUndo(info("Empty"))).toBe(false);
    expect(canActivateUndo(info("Busy"))).toBe(false);
    expect(canActivateUndo(info("Unavailable"))).toBe(false);
    expect(canActivateUndo(info("Ready"))).toBe(true);
  });
});
