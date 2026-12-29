import type { PaneSide } from "../generated/api";
import type { PlacedRow } from "./window";

/** Stable option identity for a virtual row's exact position in one pane. */
export function rowOptionId(side: PaneSide, index: number): string {
  return `pane-${side}-row-${index}`;
}

/** ARIA metadata that places one mounted option inside the full result. */
export function virtualOptionMetadata<T>(side: PaneSide, entry: PlacedRow<T>, total: number) {
  return {
    id: rowOptionId(side, entry.index),
    posInSet: entry.index + 1,
    setSize: total,
  };
}

/** Reference only a cursor option that is present in the mounted slice. */
export function activeRowOptionId<T>(side: PaneSide, entries: readonly PlacedRow<T>[]): string | undefined {
  const cursor = entries.find((entry) => entry.isCursor);
  return cursor == null ? undefined : rowOptionId(side, cursor.index);
}
