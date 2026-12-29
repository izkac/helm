import type { FileDestination, PaneSide, Row } from "../generated/api";

/**
 * The exact target an accepted drag would drop into, with the effect it would
 * submit (`pane-mouse-actions`). The drag controllers publish it from the same
 * destination their drop submits, beside the pane-level `DragFeedback` rather
 * than inside it.
 */
export interface DropTargetFeedback {
  pane: PaneSide;
  tab: number;
  effect: "copy" | "move";
  /** The destination the drop submits; `null` when it carries none and core uses the pane folder. */
  destination: FileDestination | null;
}

/** One pane's currently rendered window, as the drop target presentation reads it. */
export interface DropTargetListing {
  pane: PaneSide;
  tab: number;
  source_id: number | null | undefined;
  generation: number;
  /** The folder the pane shows, for a target that captured no destination. */
  folderPath: string | null;
  /** The row the current window holds at a listing index, or null when not rendered. */
  rowAt: (index: number) => Row | null;
}

/** What a pane shows for the drag's target: the highlighted row (if any) and its label. */
export interface DropTargetPresentation {
  /** Listing index of the highlighted child directory row; `null` for the pane folder. */
  rowIndex: number | null;
  label: string;
}

/**
 * What `listing`'s pane shows for `target`, or `null` when it has nothing it
 * can name truthfully: another pane or tab, another listing source, a child row
 * captured under a superseded generation, or an index this window does not
 * render as a directory.
 */
export function dropTargetPresentation(
  target: DropTargetFeedback | null,
  listing: DropTargetListing,
): DropTargetPresentation | null {
  if (target == null || target.pane !== listing.pane || target.tab !== listing.tab) return null;
  const destination = target.destination;
  if (destination?.source_id && listing.source_id && destination.source_id !== listing.source_id) return null;
  const verb = target.effect === "move" ? "Move" : "Copy";
  const captured = destination?.row;
  if (captured != null) {
    const row = captured.generation === listing.generation ? listing.rowAt(captured.index) : null;
    if (row == null || !row.is_dir) return null;
    return { rowIndex: captured.index, label: `${verb} into ${row.name}` };
  }
  const path = destination?.path ?? listing.folderPath;
  return path == null ? null : { rowIndex: null, label: `${verb} into ${folderName(path)}` };
}

/** The folder's own name; a root keeps its whole path. */
function folderName(path: string): string {
  const name = path.replace(/[\\/]+$/, "").split(/[\\/]/).at(-1);
  return name == null || name === "" ? path : name;
}
