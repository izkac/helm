import type { FileDestination, PaneSide, Row } from "../generated/api";
import { isParentRow } from "./parentEntry";

/** The pane folder a drop is over, as the workspace snapshot names it. */
export interface DropFolder {
  pane: PaneSide;
  tab: number;
  path: string;
}

/** The pane's currently rendered window, as a drop reads it. */
export interface RenderedListing {
  source_id: number | null | undefined;
  generation: number;
  /** The row the current window holds at a listing index, or null when not rendered. */
  rowAt: (index: number) => Row | null;
}

/** What a row node under the pointer claims to show. */
export interface HoveredRow {
  index: number;
  name: string;
}

/** A pane's resolver for a drop at window point (x, y) inside `folder`. */
export type DropTargetResolver = (folder: DropFolder, x: number, y: number) => FileDestination | null;

const ROW_OPTION_ID = /^pane-(left|right)-row-(\d+)$/;

/**
 * The row node under the pointer: its listing index (from the option id) and
 * the name it renders. `null` over background. A row node of another pane gets
 * index -1, which never resolves.
 */
export function hoveredRowAt(element: Element | null, side: PaneSide): HoveredRow | null {
  const row = element?.closest(".row");
  if (row == null) return null;
  const match = ROW_OPTION_ID.exec(row.id);
  return {
    index: match != null && match[1] === side ? Number(match[2]) : -1,
    name: row.getAttribute("aria-label") ?? "",
  };
}

/**
 * The captured drop destination core validates (`pane-mouse-actions`).
 *
 * Background, or an ordinary file row (symlink rows included), is the pane
 * folder. A real directory row is that child, with its identity from the
 * currently rendered window. The parent row (by its `is_parent` flag), a node whose index is
 * not rendered, or a recycled node that shows another name than the window
 * holds there, is no target at all (`null`) — never the pane folder.
 */
export function dropDestination(
  folder: DropFolder,
  listing: RenderedListing | null,
  hovered: HoveredRow | null,
): FileDestination | null {
  const sourceId = listing?.source_id;
  const paneFolder: FileDestination = sourceId ? { ...folder, source_id: sourceId } : { ...folder };
  if (hovered == null) return paneFolder;
  if (listing == null || !sourceId || hovered.index < 0) return null;
  const row = listing.rowAt(hovered.index);
  if (row == null || isParentRow(row) || row.name !== hovered.name) return null;
  if (!row.is_dir) return paneFolder;
  return {
    ...paneFolder,
    row: {
      index: hovered.index,
      generation: listing.generation,
      ...(row.entry_token ? { entry_token: row.entry_token } : {}),
    },
  };
}
