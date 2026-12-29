import { CoreError } from "../coreError";
import type { AliasPathError, AliasPathExpectation, ResolvedAliasPath } from "../generated/api";

/** Commit the exact typed identity shown by core, including native segments. */
export function aliasExpectation(resolution: ResolvedAliasPath): AliasPathExpectation {
  const { text, store_revision, target, directory_intent, bare, dynamic_resolution } = resolution;
  return { text, store_revision, target, directory_intent, bare,
    ...(dynamic_resolution != null ? { dynamic_resolution } : {}),
  };
}

export function aliasError(error: unknown): AliasPathError | null {
  const kind = error instanceof CoreError ? error.api.kind : null;
  return kind && typeof kind === "object" && "AliasPath" in kind ? kind.AliasPath.error : null;
}

/** Presentation of core's typed refusal; no entry grammar or resolution lives here. */
export function aliasErrorText(error: AliasPathError): string {
  switch (error.kind) {
    case "dynamic_target": return error.error.kind === "needs_resolution"
      ? "Use Show target to resolve this dynamic favorite before choosing it."
      : `This dynamic favorite cannot be used: ${error.error.kind.replaceAll("_", " ")}.`;
    case "unknown_alias": return `Unknown alias. ${(error.suggestions ?? []).map(row => row.label).join(", ")}${error.suggestions?.length ? ". " : ""}For a literal folder, use ${error.literal_hint}.`;
    case "alias_unavailable": return `Aliases are unavailable (${error.cause.replaceAll("_", " ")}).${error.diagnostic ? " " + error.diagnostic : ""}`;
    case "invalid_alias_path": return `Invalid alias path: ${error.reason.replaceAll("_", " ")}.`;
    case "target_needs_repair": return `This favorite needs repair: ${error.cause}`;
    case "not_a_folder_destination": return "This alias names a pair. Choose one folder destination.";
    case "stale_resolution": return "The alias destination changed. Review the current destination and activate again.";
    case "local_only": return `Open ${error.connection_label} through quickthorn-cli workspace.`;
    case "not_connected": return `${error.connection_label} is not connected. Open the connection first.`;
  }
}
