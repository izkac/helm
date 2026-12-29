/**
 * History retention in Settings → General (history-tab-improvements 6.4):
 * "Keep history for" (`history.keep_days`, 0 = Forever) and "Keep at most"
 * (`history.keep_jobs`).
 *
 * Core owns the ranges. The UI checks only that the text is a whole number
 * (the wire type is `u32`); every range refusal is core's typed
 * `SettingsInvalidChoice`, re-worded here from the range core names. A lower
 * limit is first sent as a dry run so the user sees how many entries would go
 * before anything is saved.
 */
import { dispatch } from "../coreCommandGateway";
import { CoreError } from "../coreError";
import type { HistorySettingsUpdate, QueryResult, SettingsSnapshot } from "../generated/api";
import { loadSettingsSnapshot, type SettingsPatch } from "./setting-controls";

export type HistoryField = "history_keep_days" | "history_keep_jobs";

export interface HistoryLimits {
  keepDays: number;
  keepJobs: number;
}

/** `quickthorn_api::HistorySettingsSnapshot::default()` — what Reset to default
 *  writes and what a missing `[history]` section reads as. */
export const HISTORY_DEFAULTS: HistoryLimits = { keepDays: 90, keepJobs: 1_000 };

const U32_MAX = 0xffff_ffff;
const KEYS: Record<HistoryField, string> = { history_keep_days: "history.keep_days", history_keep_jobs: "history.keep_jobs" };

export function historyLimitsFrom(snapshot: SettingsSnapshot): HistoryLimits {
  return {
    keepDays: snapshot.history?.keep_days ?? HISTORY_DEFAULTS.keepDays,
    keepJobs: snapshot.history?.keep_jobs ?? HISTORY_DEFAULTS.keepJobs,
  };
}

export function storedValue(limits: HistoryLimits, field: HistoryField): number {
  return field === "history_keep_days" ? limits.keepDays : limits.keepJobs;
}

/** A whole number from the field's text, or null. Values past `u32` are sent
 *  as `u32::MAX` so core refuses them with its own range. */
export function parseLimit(text: string): number | null {
  const digits = text.trim().replaceAll(",", "");
  if (!/^\d+$/.test(digits)) return null;
  return Math.min(Number(digits), U32_MAX);
}

export function notANumberMessage(field: HistoryField): string {
  return field === "history_keep_days" ? "Enter a whole number of days." : "Enter a whole number of entries.";
}

/** Whether `to` keeps less History than `from`. Zero days has no age limit. */
export function isLowering(field: HistoryField, from: number, to: number): boolean {
  if (field === "history_keep_jobs") return to < from;
  if (to === 0) return false;
  return from === 0 || to < from;
}

const count = (value: number) => value.toLocaleString("en-US");
const entries = (value: number) => `${count(value)} ${value === 1 ? "entry" : "entries"}`;

export function removalQuestion(removed: number): string {
  return `Remove ${entries(removed)} from History? This cannot be undone.`;
}

export function savedMessage(update: HistorySettingsUpdate | null): string {
  if (update?.apply_on_next_open) return "Saved. The new limit applies the next time History opens.";
  const removed = update?.removed ?? 0;
  return removed > 0 ? `Saved. ${entries(removed)} removed from History.` : "Saved.";
}

/**
 * The message for a failed preview or save. Core's range refusal names the
 * key and range (`expected 10..=100000`); the UI keeps the range and drops
 * the technical key. Anything else is core's own sentence.
 */
export function historyErrorMessage(error: unknown): string {
  if (error instanceof CoreError && error.api.kind === "SettingsInvalidChoice") {
    const range = /expected (\d+)\.\.=(\d+)/.exec(error.api.reason);
    if (range) {
      const [min, max] = [Number(range[1]), Number(range[2])];
      if (error.api.target === KEYS.history_keep_days)
        return `Enter a number of days from ${count(min)} to ${count(max)}. 0 keeps History forever.`;
      if (error.api.target === KEYS.history_keep_jobs)
        return `Enter a number of entries from ${count(min)} to ${count(max)}.`;
    }
  }
  return error instanceof Error ? error.message : String(error);
}

function patchFor(field: HistoryField, value: number): SettingsPatch {
  return field === "history_keep_days" ? { history_keep_days: value } : { history_keep_jobs: value };
}

function historyUpdateFrom(result: QueryResult | null): HistorySettingsUpdate | null {
  if (result && "HistorySettingsUpdated" in result) return result.HistorySettingsUpdated;
  if (result && "SuggestionSettingsUpdated" in result) return result.SuggestionSettingsUpdated.history ?? null;
  return null;
}

/** Ask core how many finished jobs `value` would remove, saving nothing. */
export async function previewHistoryLimit(field: HistoryField, value: number): Promise<number> {
  const removed = historyUpdateFrom(await dispatch({ UpdateSettings: { ...patchFor(field, value), dry_run: true } }))?.removed;
  // Never save a lower limit without a count to confirm against.
  if (removed == null) throw new Error("History could not count the entries this would remove. Try again.");
  return removed;
}

/** Save `value`, then read back what the store holds. */
export async function saveHistoryLimit(
  field: HistoryField,
  value: number,
): Promise<{ limits: HistoryLimits; update: HistorySettingsUpdate | null }> {
  const update = historyUpdateFrom(await dispatch({ UpdateSettings: patchFor(field, value) }));
  return { limits: historyLimitsFrom(await loadSettingsSnapshot()), update };
}
