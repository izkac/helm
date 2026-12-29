import type { TransferDraft, TransferRefusal } from "./generated/api";
import { formatBytes } from "./panel/format";

export function transferSummary(draft: TransferDraft): string {
  const origin = draft.origin?.kind === "pane" ? `${draft.origin.pane} pane` : draft.origin?.kind === "dropped" ? "dropped items" : "Unknown source";
  return `Source: ${origin} · ${draft.count} ${draft.count === 1 ? "item" : "items"} · Total: ${draft.total_bytes == null ? "Unknown" : formatBytes(draft.total_bytes)}`;
}

export function transferRefusal(reason: TransferRefusal): string {
  switch (reason) {
    case "InterpretationChanged": return "The destination's meaning changed. Check the displayed interpretation and confirm again.";
    case "StaleCapture": return "The selection or location changed. Cancel and reopen Copy or Move to choose it again.";
    case "Busy": return "Waiting for the previous destination check.";
    case "InvalidPath": return "Enter a full path of at most 1024 bytes, without control characters.";
    case "Unavailable": return "Quickthorn cannot reach the source or destination. Check that the drive or network folder is available and that you can sign in to it.";
    case "MissingDirectory": return "The destination folder does not exist. Choose an existing folder.";
    case "NotDirectory": return "The destination must be a folder for these items.";
    case "UnsupportedDirectoryAlias": return "Quickthorn cannot safely use this folder link as a destination.";
    case "ReadOnly": return "Quickthorn cannot write to this destination.";
    case "UnsupportedSource": return "Quickthorn cannot copy or move from this location.";
    case "SameSource": return "The destination is the source itself. Choose another path.";
    case "Descendant": return "A folder cannot be copied or moved into itself.";
    case "IdentityUnavailable": return "Quickthorn cannot tell whether these two folders are the same one. Choose another destination.";
  }
}
