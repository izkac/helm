/**
 * Settings → General → Thumbnails and columns: `ui.thumbnail_size`,
 * `ui.default_column_set` and `ui.thumbnail_cache_max_mb`. Core validates
 * every value; these writers answer what the store holds afterwards.
 */
import type { ColumnSetId, SettingsSnapshot, ThumbnailSize } from "../generated/api";
import { updateSettings, type SettingChoiceOption } from "./setting-controls";

export const AUTO_VIEW_LABEL = "Choose folder views automatically";
export const AUTO_VIEW_HELP =
  "Use Thumbnails for Pictures, Photos, Images and Screenshots, Tiles for Downloads, Compact for node_modules and Details elsewhere. A manual choice lasts until you leave the folder.";
export const THUMBNAIL_SIZE_LABEL = "Thumbnail size";
export const THUMBNAIL_SIZE_HELP =
  "How big pictures are in Thumbnails view (Ctrl+Shift+F1): small 64, medium 128 or large 256 pixels.";
export const DEFAULT_COLUMN_SET_LABEL = "Default columns";
export const DEFAULT_COLUMN_SET_HELP =
  "Extra columns a new pane shows. Media adds picture dimensions and Permissions adds file attributes. The Git status column shows in every set once Git status is on. Change one pane with Choose Column Set.";
export const THUMBNAIL_CACHE_LABEL = "Thumbnail memory limit";
export const THUMBNAIL_CACHE_HELP =
  "How much memory finished thumbnails may keep, in MB (8 to 1024). Older ones are dropped and redrawn when needed. Nothing is written to disk.";
export const THUMBNAIL_CACHE_DEFAULT_MB = 64;

export const THUMBNAIL_SIZE_OPTIONS: readonly SettingChoiceOption<ThumbnailSize>[] = [
  { id: "small", label: "Small" },
  { id: "medium", label: "Medium" },
  { id: "large", label: "Large" },
];

export const COLUMN_SET_OPTIONS: readonly SettingChoiceOption<ColumnSetId>[] = [
  { id: "default", label: "Standard" },
  { id: "media", label: "Media" },
  { id: "permissions", label: "Permissions" },
  { id: "git", label: "Git" },
];

export interface ThumbnailSettings {
  autoView: "on" | "off";
  size: ThumbnailSize;
  columnSet: ColumnSetId;
  cacheMb: number;
}

export function thumbnailSettingsFrom(snapshot: SettingsSnapshot): ThumbnailSettings {
  return {
    autoView: snapshot.ui.auto_view ? "on" : "off",
    size: snapshot.ui.thumbnail_size ?? "medium",
    columnSet: snapshot.ui.default_column_set ?? "default",
    cacheMb: snapshot.ui.thumbnail_cache_max_mb ?? THUMBNAIL_CACHE_DEFAULT_MB,
  };
}

export async function writeAutoView(value: "on" | "off"): Promise<"on" | "off"> {
  return thumbnailSettingsFrom(await updateSettings({ auto_view: value === "on" })).autoView;
}

export async function writeThumbnailSize(size: ThumbnailSize): Promise<ThumbnailSize> {
  return thumbnailSettingsFrom(await updateSettings({ thumbnail_size: size })).size;
}

export async function writeDefaultColumnSet(set: ColumnSetId): Promise<ColumnSetId> {
  return thumbnailSettingsFrom(await updateSettings({ default_column_set: set })).columnSet;
}

/** `null` when `text` is not a whole number; core checks the range. */
export function parseCacheMb(text: string): number | null {
  const trimmed = text.trim();
  return /^\d+$/.test(trimmed) ? Number(trimmed) : null;
}

export async function writeThumbnailCacheMb(mb: number): Promise<number> {
  return thumbnailSettingsFrom(await updateSettings({ thumbnail_cache_max_mb: mb })).cacheMb;
}
