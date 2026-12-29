import type { DocumentPreviewFor_TableWindow, ViewTarget, ViewerDocumentKind } from "../generated/api";
import type { PreviewQueryFn } from "./filePreview";

export type RichKind = "markdown" | "table" | "pdf" | "key-value" | "formatted-text";
export const TABLE_ROWS = 64;
export const TABLE_COLUMNS = 8;

export function richKind(
  path: string | null,
  documentKind: string | null,
  richPreview?: ViewerDocumentKind | null,
): RichKind | null {
  if (richPreview != null) return richPreview;
  if (documentKind === "pdf") return "pdf";
  if (/\.(md|markdown)$/i.test(path ?? "")) return "markdown";
  if (/\.(csv|tsv)$/i.test(path ?? "")) return "table";
  return null;
}

export async function readRichTable(
  query: PreviewQueryFn,
  target: ViewTarget,
  row: number,
  column: number,
  current: () => boolean,
): Promise<DocumentPreviewFor_TableWindow | undefined> {
  while (current()) {
    const answer = await query({ ViewerTableWindow: {
      target, row_offset: row, row_len: TABLE_ROWS,
      column_offset: column, column_len: TABLE_COLUMNS,
    } });
    if (!current()) return;
    if (!("ViewerTableWindow" in answer)) throw new Error("Expected a table window");
    const preview = answer.ViewerTableWindow;
    if (preview.status !== "ready") return preview;
    const window = preview.value;
    if (window.rows.length || window.exhausted) return preview;
    // indexed_rows is the high-water mark. After a backward seek, the
    // stream can advance through earlier records without changing it.
  }
}
