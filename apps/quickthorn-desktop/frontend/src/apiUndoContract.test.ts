import { describe, expect, it } from "vitest";

import type {
  ApiError,
  Command,
  MultiRenamePreviewResult,
  Query,
  QueryResult,
  UndoInfo,
  UndoState,
} from "./generated/api";

describe("the generated global undo contract", () => {
  it("accepts every bounded undo state and its query result", () => {
    const states: UndoState[] = ["Empty", "Busy", "Ready", "Unavailable"];
    const query: Query = "Undo";
    const ready: UndoInfo = {
      state: "Ready",
      source_job_id: 41,
      operation_label: "multi-rename",
    };
    const result: QueryResult = { Undo: ready };

    expect(query).toBe("Undo");
    expect(states).toEqual(["Empty", "Busy", "Ready", "Unavailable"]);
    expect(result).toEqual({ Undo: ready });
  });

  it("accepts typed undo errors without parsing their reason", () => {
    const kinds: ApiError["kind"][] = [
      "UndoEmpty",
      "UndoBusy",
      "UndoUnsupported",
      "UndoStaleState",
    ];
    const stale: ApiError = {
      kind: "UndoStaleState",
      target: "/changed.txt",
      reason: "the output changed",
    };

    expect(kinds).toHaveLength(4);
    expect(stale.target).toBe("/changed.txt");
  });

  it("accepts the apply job identity and global command id", () => {
    const preview: MultiRenamePreviewResult = {
      rows: [],
      apply_job_id: 41,
      undo_slot_armed: true,
      apply_job_completed: true,
    };
    const command: Command = { Execute: { id: "file.undo" } };

    expect(preview.apply_job_id).toBe(41);
    expect(command).toEqual({ Execute: { id: "file.undo" } });
  });
});
