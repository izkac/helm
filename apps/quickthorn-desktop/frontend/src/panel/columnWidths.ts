/**
 * Drag-resizable listing columns (UX-23).
 *
 * Name takes whatever the row has left, so only Ext, Size and Modified have
 * widths. One set serves both panes — the widths live as custom properties on
 * the document root (`--col-ext`, `--col-size`, `--col-modified`), which every
 * `.panel`'s `--panel-columns` reads with its own width-adaptive fallback. Until
 * the user first drags a column edge nothing is set and the stylesheet's
 * defaults (including the narrow-pane step) apply.
 *
 * Core owns the stored value (`ui.column_widths` in `settings.toml`) and is the
 * authority on its bounds; the clamp here only keeps a drag from asking for a
 * width core would refuse.
 */
import type { ColumnWidths, SettingsSnapshot } from "../generated/api";

/** Mirrors `quickthorn_core::settings::COLUMN_WIDTH_MIN_PX`. */
export const COLUMN_WIDTH_MIN_PX = 24;
/** Mirrors `quickthorn_core::settings::COLUMN_WIDTH_MAX_PX`. */
export const COLUMN_WIDTH_MAX_PX = 640;

export type ResizableColumn = keyof ColumnWidths;

const PROPERTY: Record<ResizableColumn, string> = {
  ext: "--col-ext",
  size: "--col-size",
  modified: "--col-modified",
};

export function clampColumnWidth(px: number): number {
  return Math.min(COLUMN_WIDTH_MAX_PX, Math.max(COLUMN_WIDTH_MIN_PX, Math.round(px)));
}

/**
 * The widths after dragging the left edge of `column` from `startX` to
 * `clientX`. Name is elastic, so the edge belongs to the column on its right:
 * dragging it left widens that column, dragging right narrows it. The other
 * two columns keep their starting widths.
 */
export function resizedWidths(
  start: ColumnWidths,
  column: ResizableColumn,
  startX: number,
  clientX: number,
): ColumnWidths {
  return { ...start, [column]: clampColumnWidth(start[column] - (clientX - startX)) };
}

export interface StyleTarget {
  setProperty: (name: string, value: string) => void;
  removeProperty: (name: string) => string;
}

/** Write the widths onto `style` (the root's), or clear them for the defaults. */
export function applyColumnWidths(style: StyleTarget, widths: ColumnWidths | null | undefined): void {
  for (const column of Object.keys(PROPERTY) as ResizableColumn[]) {
    if (widths == null) style.removeProperty(PROPERTY[column]);
    else style.setProperty(PROPERTY[column], `${widths[column]}px`);
  }
}

export function columnWidthsFromSettings(settings: SettingsSnapshot | null): ColumnWidths | null {
  return settings?.ui.column_widths ?? null;
}

export type ColumnWidthsSettingsUpdate = (patch: { column_widths: ColumnWidths }) => Promise<SettingsSnapshot>;

/** Write through the shared settings helper and refuse a store that did not take it. */
export async function persistColumnWidths(
  update: ColumnWidthsSettingsUpdate,
  widths: ColumnWidths,
): Promise<void> {
  const stored = (await update({ column_widths: widths })).ui.column_widths;
  if (stored?.ext !== widths.ext || stored.size !== widths.size || stored.modified !== widths.modified) {
    throw new Error(
      `column width persistence mismatch: requested ${widths.ext}/${widths.size}/${widths.modified}px, ` +
        `store returned ${stored == null ? "none" : `${stored.ext}/${stored.size}/${stored.modified}px`}`,
    );
  }
}

/**
 * Serialize completed drags so an older write cannot land after a newer one;
 * a refusal is reported and consumed, leaving the queue usable.
 */
export function createColumnWidthsPersistence(options: {
  write: (widths: ColumnWidths) => Promise<void>;
  onSuccess: () => void;
  onFailure: (error: unknown) => void;
}): { persist: (widths: ColumnWidths) => Promise<void> } {
  let tail = Promise.resolve();
  return {
    persist(widths) {
      tail = tail.then(async () => {
        try {
          await options.write(widths);
          options.onSuccess();
        } catch (error) {
          options.onFailure(error);
        }
      });
      return tail;
    },
  };
}
