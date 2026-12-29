import type { Query, QueryResult, Row } from "../generated/api";
import type { RenameTarget } from "../panel/inlineRename";
import { defaultPackName } from "./packPrompt";

interface ArchiveInputs {
  sourceTab?: number;
  destinationTab?: number;
  folder: string | null;
  destination: string | null;
  cursor: Pick<RenameTarget, "name" | "is_dir" | "index"> | null;
  selectedCount: number;
  pointerTarget?: { count: number; name: string };
}

/** Snapshot hints only. A filtered or incomplete listing cannot prove a name is free. */
export async function archivePromptDefaults(input: ArchiveInputs, query: (request: Query) => Promise<QueryResult>) {
  const { cursor, selectedCount, folder, destination, pointerTarget } = input;
  async function rows(tab?: number, offset = 0): Promise<Row[]> {
    if (tab == null) return [];
    try {
      const result = await query({ ListWindow: { tab, offset, len: 128 } });
      return "Window" in result ? result.Window.rows : [];
    } catch {
      return [];
    }
  }
  const [nearCursor, other] = await Promise.all([
    !pointerTarget && selectedCount === 1 ? rows(input.sourceTab, Math.max(0, (cursor?.index ?? 0) - 64)) : [],
    rows(input.destinationTab),
  ]);
  const count = pointerTarget?.count ?? (selectedCount || (cursor ? 1 : 0));
  const sourceName = pointerTarget?.name ?? (selectedCount ? nearCursor.find(row => row.selected)?.name : cursor?.name);
  return {
    name: defaultPackName({ selectedCount, cursor, folderPath: folder }),
    destination,
    destinationNames: other.filter(row => !row.is_parent).map(row => row.name),
    source: {
      folder, count, name: count === 1 ? sourceName : undefined,
      fromCursor: !pointerTarget && selectedCount === 0 && cursor != null,
    },
  };
}
