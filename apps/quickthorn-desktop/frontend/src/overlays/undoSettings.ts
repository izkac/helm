/**
 * Undo limits in Settings → General → Undo history
 * (multi-step-undo-and-redo 3.2): "Undo steps to keep"
 * (`ops.undo_max_steps`) and "Disk space for undo backups"
 * (`ops.undo_backup_max_mb`).
 *
 * Core owns the ranges. The UI checks only that the text is a whole number;
 * every range refusal is core's typed `SettingsInvalidChoice`, re-worded here
 * from the range core names, as History's limits do (`historySettings.ts`).
 */
import { CoreError } from "../coreError";
import type { OpsSettingsUpdate, SettingsSnapshot } from "../generated/api";
import { updateSettings } from "./setting-controls";
import type { SettingsSearchEntry } from "./settingsSearch";

export type UndoLimitField = keyof Required<OpsSettingsUpdate>;
export type UndoLimits = Record<UndoLimitField, number>;

/** `quickthorn_api::OpsSettingsSnapshot::default()` — what Reset to default writes
 *  and what a missing `[ops]` section reads as. */
export const UNDO_DEFAULTS: UndoLimits = { undo_max_steps: 20, undo_backup_max_mb: 512 };

/** Visible copy and ids of one limit; the search index and the row share it. */
export interface UndoLimitCopy {
  id: string;
  label: string;
  help: string;
  unit: string;
  /** Noun the range and not-a-number messages count in. */
  noun: string;
}

export const UNDO_LIMIT_COPY: Record<UndoLimitField, UndoLimitCopy> = {
  undo_max_steps: {
    id: "ops.undo_max_steps",
    label: "Undo steps to keep",
    help: "How many recent file operations Undo can reverse. When there are more, the oldest drop off; lowering this drops them right away.",
    unit: "steps",
    noun: "steps",
  },
  undo_backup_max_mb: {
    id: "ops.undo_backup_max_mb",
    label: "Disk space for undo backups",
    help: "Copies of overwritten files that Undo restores from. When they need more space, the oldest steps drop off, and an overwrite bigger than this cannot be undone.",
    unit: "MB",
    noun: "megabytes",
  },
};

/** Settings search entries for both limits, by label, synonyms and id. */
export const UNDO_SETTINGS_SEARCH: readonly SettingsSearchEntry[] = [
  {
    ...searchCopy("undo_max_steps"),
    keywords: ["undo", "redo", "steps", "history", "operations", "limit", "ops.undo_max_steps"],
  },
  {
    ...searchCopy("undo_backup_max_mb"),
    keywords: ["undo", "redo", "backup", "disk", "space", "mb", "megabytes", "overwrite", "ops.undo_backup_max_mb"],
  },
];

function searchCopy(field: UndoLimitField): Omit<SettingsSearchEntry, "keywords"> {
  const copy = UNDO_LIMIT_COPY[field];
  return { id: copy.id, section: "general", label: copy.label, description: copy.help };
}

export function undoLimitsFrom(snapshot: SettingsSnapshot): UndoLimits {
  return {
    undo_max_steps: snapshot.ops?.undo_max_steps ?? UNDO_DEFAULTS.undo_max_steps,
    undo_backup_max_mb: snapshot.ops?.undo_backup_max_mb ?? UNDO_DEFAULTS.undo_backup_max_mb,
  };
}

export function notANumberMessage(field: UndoLimitField): string {
  return `Enter a whole number of ${UNDO_LIMIT_COPY[field].noun}.`;
}

const count = (value: number) => value.toLocaleString("en-US");

/** A failed save: core's range refusal as a fix in plain words, else core's own sentence. */
export function undoLimitErrorMessage(field: UndoLimitField, error: unknown): string {
  if (error instanceof CoreError && error.api.kind === "SettingsInvalidChoice" && error.api.target === UNDO_LIMIT_COPY[field].id) {
    const range = /expected (\d+)\.\.=(\d+)/.exec(error.api.reason);
    if (range) return `Enter a number of ${UNDO_LIMIT_COPY[field].noun} from ${count(Number(range[1]))} to ${count(Number(range[2]))}.`;
  }
  return error instanceof Error ? error.message : String(error);
}

/** Save one limit through `UpdateSettings { ops }`, then read back what the store holds. */
export async function saveUndoLimit(field: UndoLimitField, value: number): Promise<UndoLimits> {
  const ops: OpsSettingsUpdate = field === "undo_max_steps" ? { undo_max_steps: value } : { undo_backup_max_mb: value };
  return undoLimitsFrom(await updateSettings({ ops }));
}
