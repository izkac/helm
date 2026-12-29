import type { FileSource, FolderDestinationInput, FolderOpenContext, FolderTransferDestination, ResolvedAliasPath } from "../generated/api";
import type { TransferQuery } from "../transferRequest";

export function destinationRefusal(destination: FolderTransferDestination): string | null {
  switch (destination.availability.kind) {
    case "available": return destination.editable_text ? null : "This path cannot be used in the destination field.";
    case "not_connected": return "Not connected. Open this folder first, for example in the other pane.";
    case "needs_repair": case "unsupported": return destination.availability.reason;
    case "not_representable": return "This path cannot be used in the destination field.";
  }
}

/** Scalar listing identity, addressed without activating the invoking pane. */
export async function pickerFileSource(query: TransferQuery, context: FolderOpenContext): Promise<FileSource> {
  const captured = context.source;
  const current = await query({ FolderContext: { pane: captured.pane } });
  if (typeof current === "string" || !("FolderContext" in current)
    || current.FolderContext.source.tab !== captured.tab
    || current.FolderContext.source.pane !== captured.pane
    || current.FolderContext.source.route_generation !== captured.route_generation) {
    throw new Error("The source location changed. Reopen Favorites to choose it again.");
  }
  const result = await query({ ListWindow: { tab: captured.tab, offset: 0, len: 0 } });
  if (typeof result === "string" || !("Window" in result) || !result.Window.source_id) {
    throw new Error("There are no transferable file rows in the invoking pane.");
  }
  return { pane: captured.pane, tab: captured.tab, source_id: result.Window.source_id,
    generation: result.Window.generation, fallback_index: result.Window.cursor_index ?? null };
}

/** Cache-only resolution, carrying the selected row's stable identity and revision. */
export async function pickerDestination(query: TransferQuery, input: FolderDestinationInput, generation: number, alias?: ResolvedAliasPath): Promise<string> {
  const addressed = input.kind === "search_result" ? { ...input, query: { ...input.query, generation } } : input;
  const result = await query({ ResolveTransferDestination: { query: { input: addressed, generation } } });
  if (typeof result === "string" || !("TransferDestination" in result)
    || result.TransferDestination.generation !== generation
    || (input.kind === "search_result" && result.TransferDestination.result_id !== input.id)) {
    throw new Error("The destination changed. Choose the folder again.");
  }
  const destination = result.TransferDestination.destination;
  // A displayed alias retains typed native data separately; its editable entry
  // does not need to be reconstructed from a native path's display spelling.
  if (alias && (destination.availability.kind === "available" || (destination.availability.kind === "not_representable" && alias.target.kind === "local"))) return alias.text;
  const reason = destinationRefusal(destination);
  if (reason) throw new Error(reason);
  return result.TransferDestination.destination.editable_text!;
}
