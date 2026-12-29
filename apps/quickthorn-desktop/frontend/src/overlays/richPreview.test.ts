import { expect, it, vi } from "vitest";
import type { QueryResult } from "../generated/api";
import { readRichTable, richKind } from "./richPreview";

it("recognizes document previews from file names and the PDF kind", () => {
  expect(richKind("notes.MD", null)).toBe("markdown");
  expect(richKind("large.tsv", null)).toBe("table");
  expect(richKind("unknown", "pdf")).toBe("pdf");
  expect(richKind("other.docx", "word")).toBeNull();
});

it("continues a table query past the first indexing budget", async () => {
  const result = (indexed_rows: number, rows: string[][]): QueryResult => ({
    ViewerTableWindow: { status: "ready", value: {
      delimiter: ",", row_offset: 40000, column_offset: 8, indexed_rows,
      rows, header: ["Field"], total_columns: 18, exhausted: false,
    } },
  });
  const query = vi.fn()
    .mockResolvedValueOnce(result(100000, []))
    .mockResolvedValueOnce(result(100000, []))
    .mockResolvedValueOnce(result(100000, [["value"]]));
  await expect(readRichTable(query, "quick-view", 40000, 8, () => true))
    .resolves.toMatchObject({ status: "ready", value: { rows: [["value"]] } });
  expect(query).toHaveBeenCalledTimes(3);
  expect(query).toHaveBeenLastCalledWith({ ViewerTableWindow: {
    target: "quick-view", row_offset: 40000, row_len: 64, column_offset: 8, column_len: 8,
  } });
});

it("drops a table answer from a retired target without indexing another chunk", async () => {
  const query = vi.fn(async (): Promise<QueryResult> => ({
    ViewerTableWindow: { status: "ready", value: {
      delimiter: ",", row_offset: 40000, column_offset: 0, indexed_rows: 20000,
      rows: [], header: null, total_columns: 2, exhausted: false,
    } },
  }));
  const current = vi.fn().mockReturnValueOnce(true).mockReturnValueOnce(false);
  await expect(readRichTable(query, "quick-view", 40000, 0, current)).resolves.toBeUndefined();
  expect(query).toHaveBeenCalledTimes(1);
});
