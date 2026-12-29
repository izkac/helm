/**
 * Folder-suggestion settings (folder-suggestions 9.4): the switch, the two
 * include switches, the exclusion list and Clear suggestions.
 *
 * Every write goes through the shared typed path (`Command::UpdateSettings`
 * or the registered `folders.clear_suggestions` command), and the panel then
 * shows what core stored and what core reports it did. Nothing here composes
 * a store outcome: the deletion, purge and clear messages are projections of
 * core's typed results (`SuggestionSettingsUpdated`, `ClearSuggestions`).
 */
import { createSignal } from "solid-js";
import { query } from "../api";
import { dispatch, execute } from "../coreCommandGateway";
import type { ExclusionPurgeOutcome, QueryResult, SettingsSnapshot, SuggestionSettingsTransition } from "../generated/api";
import { loadSettingsSnapshot, type SettingsPatch } from "./setting-controls";

/** `MAX_EXCLUSION_PATTERNS` in core; shown as the editor's visible limit. */
export const MAX_EXCLUSIONS = 64;

export interface SuggestionSettings {
  /** `navigation.record_recent_folders`: the master switch the others nest under. */
  recentFolders: boolean;
  enabled: boolean;
  network: boolean;
  removable: boolean;
  exclusions: string[];
}

export function suggestionSettingsFrom(snapshot: SettingsSnapshot): SuggestionSettings {
  const navigation = snapshot.navigation;
  return {
    recentFolders: navigation?.record_recent_folders ?? true,
    enabled: navigation?.folder_suggestions ?? false,
    network: navigation?.suggest_network_folders ?? false,
    removable: navigation?.suggest_removable_folders ?? false,
    exclusions: [...(navigation?.suggestion_exclusions ?? [])],
  };
}

export async function loadSuggestionSettings(): Promise<SuggestionSettings> {
  return suggestionSettingsFrom(await loadSettingsSnapshot());
}

/** The suggestion switches are effective only while recent folders are kept. */
export function effective(settings: SuggestionSettings): boolean {
  return settings.recentFolders && settings.enabled;
}

type Updated = Extract<QueryResult, { SuggestionSettingsUpdated: unknown }>["SuggestionSettingsUpdated"];

export interface SuggestionWrite {
  /** What the store holds afterwards; the panel displays this, not the request. */
  settings: SuggestionSettings;
  /** Core's typed transition outcome, when the write changed suggestion state. */
  outcome: Updated | null;
}

/** The latest suggestion transition from ANY settings write (including the
 *  master "Keep recent folders" switch), so the suggestion group can report it. */
const [latestOutcome, setLatestOutcome] = createSignal<{ outcome: Updated } | null>(null);
export { latestOutcome };

/** Write one patch, then read the store back. A refusal throws core's typed error. */
export async function writeSuggestionSettings(patch: SettingsPatch): Promise<SuggestionWrite> {
  const result = await dispatch({ UpdateSettings: patch });
  const outcome = result && typeof result === "object" && "SuggestionSettingsUpdated" in result ? result.SuggestionSettingsUpdated : null;
  if (outcome) setLatestOutcome({ outcome });
  return { settings: suggestionSettingsFrom(await loadSettingsSnapshot()), outcome };
}

export function deletionMessage(transition: SuggestionSettingsTransition | null | undefined): string | null {
  if (!transition) return null;
  if (transition.kind === "deleted") return "Learned folders were deleted.";
  return "Suggestions are off, but these files could not be deleted yet: " + transition.paths.join(", ")
    + ". Quickthorn retries the next time it starts.";
}

/** What turning recent folders off, or Clear recent folders, did to the saved list. */
export function recentFoldersMessage(transition: SuggestionSettingsTransition | null | undefined): string | null {
  if (!transition) return null;
  if (transition.kind === "deleted") return "Saved recent folders were deleted.";
  return "These recent-folder files could not be deleted: " + transition.paths.join(", ")
    + ". Close other Quickthorn windows and try again.";
}

export function purgeMessage(purge: ExclusionPurgeOutcome | null | undefined): string | null {
  if (purge === "completed") return "Matching suggestions were removed.";
  if (purge === "pending") return "Matching suggestions are hidden and will be removed at the next save.";
  return null;
}

/** One status line for a write: what core says it did. */
export function outcomeMessage(outcome: Updated | null): string | null {
  if (!outcome) return null;
  const suggestions = deletionMessage(outcome.disabled) ?? purgeMessage(outcome.purge)
    ?? (outcome.fresh ? "Suggestions are on. Quickthorn starts learning from your next visits." : null);
  return [recentFoldersMessage(outcome.recent_folders), suggestions].filter(Boolean).join(" ") || null;
}

/** How many folders are stored now; Clear asks with this count. */
export async function suggestionCount(): Promise<number> {
  const result = await query({ FolderSuggestions: { offset: 0, len: 1 } });
  if (!("FolderSuggestions" in result)) throw new Error("expected a FolderSuggestions result");
  return Number(result.FolderSuggestions.total);
}

/** Clear every learned folder; answers the count core removed. */
export async function clearSuggestions(): Promise<number> {
  const result = await execute("folders.clear_suggestions");
  if (!result || !("ClearSuggestions" in result)) throw new Error("expected a Clear suggestions outcome");
  return Number(result.ClearSuggestions.removed);
}

export function clearConfirmation(count: number): string {
  return count === 1 ? "Clear 1 learned folder? This cannot be undone." : `Clear ${count} learned folders? This cannot be undone.`;
}

export function clearedMessage(count: number): string {
  return count === 1 ? "1 folder cleared." : `${count} folders cleared.`;
}
