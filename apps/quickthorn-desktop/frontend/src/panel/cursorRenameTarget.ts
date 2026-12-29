import type { PaneSide, WindowResult } from "../generated/api";
import type { RenameTarget } from "./inlineRename";

/** Called inside the command gateway, after queued cursor input. Never use
 * a display preview or an older rendered row to choose a rename target. */
export async function readCursorRenameTarget(
  pane: PaneSide,
  tab: number,
  read: (offset: number, len: number) => Promise<WindowResult | null>,
  current: () => boolean,
): Promise<RenameTarget | null> {
  if (!current()) return null;
  const status = await read(0, 0);
  const index = status?.cursor_index;
  if (!current() || index == null || status == null) return null;
  const window = await read(index, 1);
  const row = window?.rows[0];
  if (!current() || !window || !row || !window.source_id || window.source_id !== status.source_id
    || window.generation !== status.generation || window.cursor_index !== index) return null;
  return {
    pane, tab, index, source_id: window.source_id, generation: window.generation,
    name: row.name, is_dir: row.is_dir, is_parent: row.is_parent, entry_token: row.entry_token ?? undefined,
  };
}
