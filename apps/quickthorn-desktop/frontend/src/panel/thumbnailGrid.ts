/**
 * Thumbnails view and column-set cells for the file panel.
 *
 * Core owns the view mode, the grid width `Up`/`Down` step by, every cell's
 * value and the decoded PNGs. This module only does geometry (how many tiles
 * fit, how tall a tile is) and turns a cell into display text.
 *
 * The grid reuses the panel's row virtualizer: each entry gets
 * `tileHeight / columns` pixels of scroll height, so the windowing,
 * overscan and cursor-reveal arithmetic run unchanged in entry units.
 */
import type { ColumnCells, ColumnSetId, ThumbnailCell, ThumbnailSize } from "../generated/api";
import { query } from "../api";

const PIXELS: Record<ThumbnailSize, number> = { small: 64, medium: 128, large: 256 };
/** Tile padding around the image, and the one-line name under it. */
const TILE_PAD_PX = 16;
const TILE_LABEL_PX = 28;
/** Core clamps `view.grid_columns` to the same range. */
const MAX_GRID_COLUMNS = 64;

export interface TileGeometry {
  imagePx: number;
  widthPx: number;
  heightPx: number;
}

export function tileGeometry(size: ThumbnailSize): TileGeometry {
  const imagePx = PIXELS[size];
  return { imagePx, widthPx: imagePx + TILE_PAD_PX, heightPx: imagePx + TILE_PAD_PX + TILE_LABEL_PX };
}

/** Tiles per grid row for a viewport `widthPx` wide; never below one. */
export function gridColumnsFor(widthPx: number, tile: TileGeometry): number {
  if (!(widthPx > 0)) return 1;
  return Math.min(MAX_GRID_COLUMNS, Math.max(1, Math.floor(widthPx / tile.widthPx)));
}

/**
 * Where the window's tiles sit: the grid row the window starts in, and how
 * many empty cells pad the first row so every entry lands in its own column.
 */
export function gridPlacement(offset: number, columns: number): { topRow: number; leading: number } {
  const cols = Math.max(1, columns);
  return { topRow: Math.floor(offset / cols), leading: offset % cols };
}

/** Header for the set's extra column; `null` when the set adds none here. */
export function columnSetLabel(set: ColumnSetId | undefined): string | null {
  if (set === "media") return "Dimensions";
  if (set === "permissions") return "Attributes";
  return null;
}

/** Display text and a tooltip for one row's extra cell. */
export function columnCellText(cell: ColumnCells | undefined): { text: string; title?: string } {
  if (cell == null) return { text: "" };
  if (cell.attributes != null) return { text: cell.attributes, title: attributeTitle(cell.attributes) };
  const media = cell.media;
  if (media == null) return { text: "" };
  if (media === "pending") return { text: "…", title: "Reading image header" };
  const { width, height, taken } = media.ready;
  const dimensions = width != null && height != null ? `${width} × ${height}` : "";
  const title = taken != null ? `Taken ${taken}` : undefined;
  return { text: dimensions || (taken ?? ""), title };
}

const ATTRIBUTE_NAMES: Record<string, string> = {
  r: "read-only",
  h: "hidden",
  s: "system",
  x: "executable",
  l: "link",
};

function attributeTitle(letters: string): string | undefined {
  const names = [...letters].map((letter) => ATTRIBUTE_NAMES[letter]).filter(Boolean);
  return names.length > 0 ? names.join(", ") : undefined;
}

/** The core key of a ready thumbnail, else `null` (show the file-type icon). */
export function thumbnailKey(cell: ThumbnailCell | null | undefined): string | null {
  return cell != null && typeof cell === "object" ? cell.ready.key : null;
}

// ponytail: FIFO of data URLs, a few MB at most; core's own cache is the
// bounded one (ui.thumbnail_cache_max_mb). Swap for LRU if scrolling back
// visibly refetches.
const MAX_CACHED_URLS = 512;
const urls = new Map<string, Promise<string | null>>();

/** A `data:` URL for a core thumbnail key; `null` once core evicted it. */
export function thumbnailUrl(key: string): Promise<string | null> {
  const cached = urls.get(key);
  if (cached) return cached;
  const pending = query({ Thumbnail: { key } }).then(
    (result) => {
      const image = result != null && "Thumbnail" in result ? result.Thumbnail : null;
      if (image == null) urls.delete(key);
      return image == null ? null : `data:image/png;base64,${image.png_base64}`;
    },
    () => {
      urls.delete(key);
      return null;
    },
  );
  urls.set(key, pending);
  if (urls.size > MAX_CACHED_URLS) {
    const oldest = urls.keys().next().value;
    if (oldest !== undefined) urls.delete(oldest);
  }
  return pending;
}
