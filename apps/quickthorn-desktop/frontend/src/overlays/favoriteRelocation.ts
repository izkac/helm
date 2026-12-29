import type { FavoriteMutationResult, FavoriteRelocationObservation, FolderOpenContext, FolderOpenMode, FolderOpenResult, HotlistGoArgs, HotlistRelocateResult } from "../generated/api";

/** Presentation handoff only; the original opaque offer owns confirmation authority. */
export interface FavoriteRelocationHandoff {
  result: FolderOpenResult;
  context: FolderOpenContext;
  args: HotlistGoArgs;
}
export interface RelocationPromptState {
  mode?: FolderOpenMode;
  observation: FavoriteRelocationObservation;
  revision: string;
  visible: boolean;
  submitting: boolean;
  canUpdate: boolean;
  canOpenOnce: boolean;
  message: string;
  expiresAt?: string;
  result?: HotlistRelocateResult;
  mutation?: FavoriteMutationResult;
  open?: FolderOpenResult;
}
export function relocationMessage(result: FavoriteRelocationObservation): string {
  switch (result.status) {
    case "offered": return `Moved to ${result.candidate} — update favorite?`;
    case "in_trash": return "The folder is in the Recycle Bin or Trash. Restore it there before opening.";
    case "not_found": return result.limited_coverage ? "Folder not found. Search coverage was limited; it may be outside the searched locations." : "Folder not found on its recorded volume.";
    case "ambiguous": return "More than one folder matched. Edit the path to choose the intended folder.";
    case "volume_unavailable": return "The recorded volume is unavailable. Reconnect it and try again.";
    case "volume_mismatch": return "A different volume is mounted at this location. Reconnect the recorded volume.";
    case "timed_out": return "The folder lookup timed out. Try opening again.";
    case "busy": return "The folder lookup is busy. Try opening again.";
  }
}
export function relocationConfirmationMessage(result: HotlistRelocateResult): string {
  switch (result.status) {
    case "updated": return "Saved. Opening the updated favorite.";
    case "open_once": return "Opening once. Favorite unchanged.";
    case "revision_conflict": return "Favorites changed elsewhere. Update was not saved." + (result.open_once_available ? " You can still open this verified folder once." : " Open again to look up the folder.");
    case "verification_failed": return "Folder verification failed. " + result.error.reason;
    case "stale_offer": return ({
      unknown_token: "This relocation offer is no longer available. Open the favorite again.",
      expired: "This relocation offer expired. Open the favorite again.",
      target_changed: "The favorite changed or was removed. Open it again.",
      candidate_changed: "The offered folder moved or changed. Open the favorite again.",
      superseded: "A newer activation replaced this offer. Open the favorite again.",
      context_changed: "The destination changed. Open the favorite again from the intended pane.",
    })[result.reason];
  }
}
