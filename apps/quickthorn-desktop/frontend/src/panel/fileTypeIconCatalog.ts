import { invoke } from "@tauri-apps/api/core";

import { phosphorPaths } from "../icons/phosphor";
import {
  EMBEDDED_ICON_BATCH_SIZE,
  ICON_BATCH_SIZE,
  type EmbeddedIconRequest,
  type FileTypeRequest,
} from "./fileTypeIcons";
import { IconDataCache, iconStringBytes } from "./iconDataCache";

// Bundled, authored type marks on Quickthorn's existing Phosphor file outline.
// Same 256-unit grid, 16-unit strokes and currentColor as the generic glyph.
// This module is loaded only after the bounded rows have already rendered.
const marks = {
  text: "M80 120H176V136H80ZM80 152H176V168H80ZM80 184H144V200H80Z",
  code: "M100 116L112 128L84 156L112 184L100 196L60 156ZM156 116L196 156L156 196L144 184L172 156L144 128Z",
  image: "M72 192L108 140L132 168L152 144L184 192ZM176 120A12 12 0 1 1 152 120A12 12 0 1 1 176 120Z",
  audio: "M120 112H176V128H136V180A24 20 0 1 1 120 161Z",
  video: "M96 112L176 156L96 200Z",
  archive: "M112 112H128V128H112ZM128 128H144V144H128ZM112 144H128V160H112ZM128 160H144V176H128ZM112 176H128V192H112Z",
  pdf: "M88 112H132A32 32 0 0 1 132 176H104V200H88ZM104 128V160H132A16 16 0 0 0 132 128Z",
  table: "M72 112H184V200H72ZM88 128V144H112V128ZM128 128V144H168V128ZM88 160V184H112V160ZM128 160V184H168V160Z",
  executable: "M80 124L120 156L80 188L70 176L95 156L70 136ZM128 176H180V192H128Z",
  binary: "M84 120H116V152H84ZM140 120H172V152H140ZM84 164H116V196H84ZM140 164H172V196H140Z",
  config: "M76 132H112V148H76ZM136 132H180V148H136ZM112 124H136V156H112ZM76 172H144V188H76ZM168 172H180V188H168ZM144 164H168V196H144Z",
  shortcut: "M92 188L156 124H120V108H184V172H168V136L104 200Z",
};
const groups: [keyof typeof marks, string][] = [
  ["text", "txt md markdown log rst rtf"],
  ["code", "rs js jsx ts tsx mjs cjs json toml yaml yml xml html css scss py sh bash c h cpp hpp go java rb php sql"],
  ["image", "png jpg jpeg gif webp svg avif bmp ico tiff tif heic"],
  ["audio", "mp3 wav flac ogg m4a aac opus"],
  ["video", "mp4 webm mov mkv avi m4v"],
  ["archive", "zip gz bz2 xz tar 7z rar zst"],
  ["pdf", "pdf"],
  ["table", "csv tsv xls xlsx ods"],
  ["executable", "exe msi com scr app appimage bat cmd ps1"],
  ["binary", "bin dat pak dll so dylib sys lib o obj a wasm db sqlite sqlite3"],
  ["config", "ini cfg conf env properties lock"],
  ["shortcut", "lnk url desktop"],
];
const artwork = new Map(groups.flatMap(([kind, extensions]) =>
  extensions.split(" ").map((extension) => [extension, phosphorPaths.file + marks[kind]] as const),
));

export function lookup(extension: string): string | null {
  return artwork.get(extension) ?? null;
}

// ------------------------------------------------- the system icon theme ---
/**
 * The pixel size asked for when the caller names none, as the large settings
 * preview does. Panes pass the exact pixels a row covers: system themes draw
 * their small icons separately, and a shrunken large one looks blurred.
 */
export const THEMED_ICON_REQUEST_PX = 48;

// Entry caps bound null answers and bookkeeping independently of image bytes.
const delivered = new IconDataCache<string | null>(512, iconStringBytes);
// Pending promises are separate from evictable results: neither byte pressure
// nor navigation can forget a request while another pane is still joining it.
const pending = new Map<string, Promise<string | null>>();
const MAX_PENDING_TYPES = 2 * ICON_BATCH_SIZE;
const MAX_TYPE_KEY_UNITS = 1024;

/** Resident types share artwork across panes; eviction permits a new delivery.
 * The return map has its own byte cap, so a large batch cannot bypass the store. */
export async function resolveThemed(
  requests: readonly FileTypeRequest[],
  sizePx = THEMED_ICON_REQUEST_PX,
): Promise<ReadonlyMap<string, string>> {
  const unique = [...new Map(requests.slice(0, ICON_BATCH_SIZE)
    .filter(({ key }) => key.length <= MAX_TYPE_KEY_UNITS)
    .map(request => [request.key, request])).values()];
  const slot = (key: string) => `${sizePx}/${key}`;
  const unknown = ({ key }: FileTypeRequest) => !delivered.has(slot(key)) && !pending.has(slot(key));
  let wanted = unique.filter(unknown);
  // Backpressure waits for capacity; it never caches a temporary busy state as
  // a missing icon. Normal two-pane scheduling fits exactly in this bound.
  while (pending.size + wanted.length > MAX_PENDING_TYPES) {
    await Promise.race(pending.values());
    wanted = unique.filter(unknown);
  }
  let asked: Promise<void> | undefined;
  if (wanted.length > 0) {
    const batch = new IconDataCache<string | null>(ICON_BATCH_SIZE, iconStringBytes);
    asked = (async () => {
      try {
        const resolved = await invoke<{ key: string; src: string }[]>("resolve_file_type_icons", {
          requests: wanted.map(({ key, name, is_dir }) => ({ key, name, ...(is_dir ? { is_dir: true } : {}) })),
          sizePx,
        });
        for (const { key } of wanted) {
          const src = resolved.find(answer => answer.key === key)?.src ?? null;
          if (!batch.set(key, src)) batch.set(key, null);
        }
        for (const [key, src] of batch.snapshot()) delivered.set(slot(key), src);
      } catch (error) {
        for (const { key } of wanted) delivered.set(slot(key), null);
        throw error;
      }
    })();
    for (const { key } of wanted) {
      pending.set(slot(key), asked.then(() => batch.get(key) ?? null, () => null));
    }
    // Register cleanup after the promises, including synchronous invoke failure.
    const release = () => { for (const { key } of wanted) pending.delete(slot(key)); };
    void asked.then(release, release);
  }
  // Capture shared promises before settlement deletes their pending entries.
  const answers = unique.map(({ key }) => [key, pending.get(slot(key)) ?? delivered.get(slot(key))] as const);
  if (asked) await asked;
  const art = new IconDataCache<string>(ICON_BATCH_SIZE, iconStringBytes);
  for (const [key, answer] of answers) {
    const src = await answer;
    if (src) art.set(key, src);
  }
  return art.snapshot();
}

// ----------------------------------------- per-file embedded icon channel ---
export { EMBEDDED_ICON_BATCH_SIZE, type EmbeddedIconRequest };

// Separate from `delivered` so executable-heavy folders cannot evict shared
// per-type icons.
const embeddedDelivered = new IconDataCache<string | null>(512, iconStringBytes);
const embeddedPending = new Map<string, Promise<string | null>>();
const MAX_EMBEDDED_PENDING = 2 * EMBEDDED_ICON_BATCH_SIZE;

/** Resolve bounded per-file embedded icons for visible allowlisted local rows. */
export async function resolveEmbedded(
  tab: number,
  generation: number,
  requests: readonly EmbeddedIconRequest[],
  sizePx = THEMED_ICON_REQUEST_PX,
): Promise<ReadonlyMap<string, string>> {
  const unique = [...new Map(
    requests
      .slice(0, EMBEDDED_ICON_BATCH_SIZE)
      .filter(({ key, cacheKey }) => key.length <= MAX_TYPE_KEY_UNITS && cacheKey.length <= MAX_TYPE_KEY_UNITS)
      .map(request => [request.cacheKey, request]),
  ).values()];
  const slot = (cacheKey: string) => `${sizePx}/${cacheKey}`;
  const unknown = ({ cacheKey }: EmbeddedIconRequest) =>
    !embeddedDelivered.has(slot(cacheKey)) && !embeddedPending.has(slot(cacheKey));
  let wanted = unique.filter(unknown);
  while (embeddedPending.size + wanted.length > MAX_EMBEDDED_PENDING) {
    await Promise.race(embeddedPending.values());
    wanted = unique.filter(unknown);
  }
  let asked: Promise<void> | undefined;
  if (wanted.length > 0) {
    const batch = new IconDataCache<string | null>(EMBEDDED_ICON_BATCH_SIZE, iconStringBytes);
    asked = (async () => {
      try {
        const resolved = await invoke<{ key: string; src: string }[]>("resolve_embedded_file_icons", {
          tab,
          generation,
          requests: wanted.map(({ cacheKey, name, size, mtime, is_dir }) => ({
            key: cacheKey,
            name,
            size,
            mtime,
            ...(is_dir ? { is_dir: true } : {}),
          })),
          sizePx,
        });
        for (const { cacheKey } of wanted) {
          const src = resolved.find(answer => answer.key === cacheKey)?.src ?? null;
          if (!batch.set(cacheKey, src)) batch.set(cacheKey, null);
        }
        for (const [cacheKey, src] of batch.snapshot()) embeddedDelivered.set(slot(cacheKey), src);
      } catch (error) {
        for (const { cacheKey } of wanted) embeddedDelivered.set(slot(cacheKey), null);
        throw error;
      }
    })();
    for (const { cacheKey } of wanted) {
      embeddedPending.set(slot(cacheKey), asked.then(() => batch.get(cacheKey) ?? null, () => null));
    }
    const release = () => { for (const { cacheKey } of wanted) embeddedPending.delete(slot(cacheKey)); };
    void asked.then(release, release);
  }
  const answers = unique.map(({ key, cacheKey }) => [key, embeddedPending.get(slot(cacheKey)) ?? embeddedDelivered.get(slot(cacheKey))] as const);
  if (asked) await asked;
  const art = new IconDataCache<string>(EMBEDDED_ICON_BATCH_SIZE, iconStringBytes);
  for (const [key, answer] of answers) {
    const src = await answer;
    if (src) art.set(key, src);
  }
  return art.snapshot();
}
