import type { Row } from "../generated/api";

/** Presentation only; full row.name remains the identity and accessible name. */
export function fileNameParts(row: Pick<Row, "name" | "is_dir">): { stem: string; extension: string } {
  const dot = row.name.lastIndexOf(".");
  if (row.is_dir || dot <= 0 || dot === row.name.length - 1) {
    return { stem: row.name, extension: "" };
  }
  return { stem: row.name.slice(0, dot), extension: row.name.slice(dot + 1) };
}

/**
 * The extension column's text while an inline rename draft is open.
 *
 * The cell is a duplicate *view* of the one basename editor beside it, never a
 * second source of truth: it follows the draft so it cannot state an extension
 * the pending name no longer has (review round 2, finding 1). Same split rules
 * as {@link fileNameParts}, applied to the draft instead of the row.
 */
export function pendingExtension(
  draftText: string,
  isDir: boolean,
): string {
  return fileNameParts({ name: draftText, is_dir: isDir }).extension;
}
