import type { SettingsSnapshot } from "../generated/api";
import { DEFAULT_SPLIT_PERCENT } from "./splitter";

/** Resolve pane geometry from the settings snapshot fetched before first render. */
export function paneSplitFromSettings(
  settings: SettingsSnapshot | null,
): number {
  return settings?.ui.pane_split_percent ?? DEFAULT_SPLIT_PERCENT;
}

export type PaneSplitSettingsUpdate = (patch: {
  pane_split_percent: number;
}) => Promise<SettingsSnapshot>;

/** Use the shared dispatch/re-query helper and reject a stale or no-op result. */
export async function persistPaneSplitSetting(
  update: PaneSplitSettingsUpdate,
  percent: number,
): Promise<void> {
  const stored = await update({ pane_split_percent: percent });
  if (stored.ui.pane_split_percent !== percent) {
    throw new Error(
      `pane split persistence mismatch: requested ${percent}%, store returned ${String(stored.ui.pane_split_percent)}%`,
    );
  }
}

export interface PaneSplitPersistenceOptions {
  write: (percent: number) => Promise<void>;
  onSuccess: (percent: number) => void;
  onFailure: (error: unknown) => void;
}

export interface PaneSplitPersistence {
  /** Queue one completed interaction. The returned promise always settles. */
  persist: (percent: number) => Promise<void>;
}

/**
 * Serialize completed splitter writes so an older store write cannot land
 * after a newer one. Refusals are reported and consumed, leaving the queue
 * available for the next completion.
 */
export function createPaneSplitPersistence(
  options: PaneSplitPersistenceOptions,
): PaneSplitPersistence {
  let tail = Promise.resolve();

  return {
    persist(percent) {
      const settled = tail.then(async () => {
        try {
          await options.write(percent);
          options.onSuccess(percent);
        } catch (error) {
          options.onFailure(error);
        }
      });
      tail = settled;
      return settled;
    },
  };
}

/** Clear a prior splitter refusal, then queue this completed interaction. */
export function completePaneSplit(
  persistence: Pick<PaneSplitPersistence, "persist">,
  clearError: () => void,
  percent: number,
): void {
  clearError();
  void persistence.persist(percent);
}
