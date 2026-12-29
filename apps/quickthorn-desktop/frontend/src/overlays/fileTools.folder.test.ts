import { describe, expect, it, vi } from "vitest";

import type { Command, FileSource, FolderTarget, QueryResult } from "../generated/api";
import { createFileToolController } from "./fileTools";

const MARKED_SOURCE: FileSource = { source_id: 7, pane: "left", tab: 1, generation: 4, fallback_index: null };
const FOLDER: FolderTarget = { pane: "left", tab: 1, source_id: 7, path: "/home/user/projects" };

function controller(folder: FolderTarget | null) {
  const dispatch = vi.fn(async (_command: Command): Promise<QueryResult | null> => ({
    FileToolStarted: { request_id: 5, total: 1 },
  }));
  // A failed window ends paging at once; only the start request matters here.
  const query = vi.fn(async () => ({ FileTool: { state: "Failed", rows: [], total: 0 } }) as unknown as QueryResult);
  const tool = createFileToolController({
    dispatch,
    query,
    source: () => MARKED_SOURCE,
    folder: () => folder,
    wait: async () => undefined,
  });
  return { tool, dispatch };
}

describe("folder Properties dialog capture", () => {
  it("starts the dialog for the captured folder, never the pane's marked files", async () => {
    const { tool, dispatch } = controller(FOLDER);

    await tool.open("Properties");

    expect(dispatch.mock.calls[0]?.[0]).toEqual({ PrepareFolderProperties: { folder: FOLDER } });
    expect(
      dispatch.mock.calls.some(([command]) => typeof command === "object" && "PrepareFileTool" in command),
    ).toBe(false);
    expect(tool.snapshot().requestId).toBe(5);
  });

  it("keeps the chosen-set capture when no folder was captured", async () => {
    const { tool, dispatch } = controller(null);

    await tool.open("Properties");

    expect(dispatch.mock.calls[0]?.[0]).toEqual({
      PrepareFileTool: { purpose: "Properties", source: MARKED_SOURCE },
    });
  });
});
