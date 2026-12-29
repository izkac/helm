import type { Row } from "../generated/api";
import { fileNameParts } from "./fileNameParts";
import { IconDataCache, iconStringBytes } from "./iconDataCache";

// Independent of directory size; excess rows simply retain their generic icon.
export const ICON_WINDOW_LIMIT = 200;
export const ICON_CACHE_LIMIT = 64;
export const ICON_BATCH_SIZE = 16;
export const EMBEDDED_ICON_BATCH_SIZE = 8;
export const EMBEDDED_ICON_CACHE_LIMIT = 64;
const EMBEDDED_FILE_EXTENSIONS = new Set(["exe", "lnk", "ico", "cur", "ani", "scr", "icns", "desktop"]);
type IconRow = Pick<Row, "name" | "is_dir" | "is_symlink"> & Partial<Pick<Row, "size" | "mtime">>;

export interface EmbeddedIconRequest {
  readonly key: string;
  readonly cacheKey: string;
  readonly name: string;
  readonly size: number;
  readonly mtime: number | null;
  readonly is_dir?: boolean;
}

export interface EmbeddedWindowContext {
  readonly tab: number;
  readonly generation: number;
  readonly scopeKey: string;
}

/**
 * An image the system supplied for a type or a file, as a self-describing
 * `data:` URL. It carries its own colours and cannot recolour with the row.
 * A row without one draws Quickthorn's own `FileArtwork`.
 */
export interface FileTypeArt {
  readonly src: string;
}

/**
 * One type to resolve against the system icon theme: the key rows are keyed
 * by, plus one real listing name of that type. The platform derives the
 * content type from the name as text — it never opens the file.
 */
export interface FileTypeRequest {
  readonly key: string;
  readonly name: string;
  /** Existing listing kind, never probed from the file. Omitted means file. */
  readonly is_dir?: boolean;
}

type Catalog = {
  /**
   * System artwork for a bounded batch, keyed by request key. Optional: without
   * it every row keeps Quickthorn's artwork.
   */
  resolveThemed?: (requests: readonly FileTypeRequest[], sizePx?: number) => Promise<ReadonlyMap<string, string>>;
  /**
   * Per-file embedded artwork for a bounded batch of visible allowlisted local
   * rows. Optional: a catalog without it stays per-type only.
   */
  resolveEmbedded?: (
    tab: number,
    generation: number,
    requests: readonly EmbeddedIconRequest[],
    sizePx?: number,
  ) => Promise<ReadonlyMap<string, string>>;
};

export function isEmbeddedIconCandidate(row: Pick<Row, "name" | "is_dir" | "is_symlink">): boolean {
  if (row.is_symlink) return false;
  if (row.is_dir) return row.name.length > 4 && row.name.toLowerCase().endsWith(".app");
  return EMBEDDED_FILE_EXTENSIONS.has(fileNameParts(row).extension.toLowerCase());
}

export function embeddedIconKey(row: IconRow): string {
  if (!isEmbeddedIconCandidate(row)) return "";
  return `/embedded/${row.name}\u0000${row.size ?? 0}\u0000${row.mtime ?? ""}`;
}

export function fileTypeKey(row: IconRow): string {
  if (row.is_symlink) return "";
  // '/' cannot occur in a filename extension, keeping synthetic kind/name
  // keys distinct without changing the existing bundled extension catalog.
  if (row.is_dir) return "/directory";
  const extension = fileNameParts(row).extension.toLowerCase();
  return extension || `/name/${row.name}`;
}

/** The image in `art`, or `undefined` when there is none. */
export function themedArt(art: FileTypeArt | undefined): string | undefined {
  return art?.src;
}

/**
 * Which themed image a row should draw, given the one it was handed (`src`)
 * and the one that already failed to decode in this row's cell (`failed`).
 *
 * A themed answer is a `data:` URL built from bytes the icon theme supplied,
 * and Quickthorn does not decode them — it only checks the format. A file with a
 * valid PNG or SVG header and unrenderable content therefore reaches the
 * browser, fails silently, and would leave that one row with an *empty* icon
 * cell: the single state in which "no row is ever without an icon" breaks.
 * Answering `undefined` sends the row back down `EntryIcon`'s fallback chain
 * to Quickthorn's artwork, which is the same place a type with no themed icon
 * at all ends up.
 *
 * Compared by value rather than with a boolean flag because pane rows are
 * recycled: the same component instance is reused for a different row on
 * scroll, and a flag would suppress a perfectly good icon for whatever row
 * landed there next.
 */
export function usableThemedSrc(
  src: string | undefined,
  failed: string | null,
): string | undefined {
  return src !== undefined && src === failed ? undefined : src;
}

/** One pane owns one cancellable task and one catalog load, never row-level promises. */
export function createFileTypeIcons(options: {
  publish: (art: ReadonlyMap<string, FileTypeArt>) => void;
  load?: () => Promise<Catalog>;
  schedule?: (job: () => void) => () => void;
}) {
  const load = options.load ?? (() => import("./fileTypeIconCatalog"));
  const schedule = options.schedule ?? ((job: () => void) => {
    const timer = setTimeout(job, 0);
    return () => clearTimeout(timer);
  });
  // One entry per type: the system's image, or `null` when it has none or could
  // not be asked. Absent means "not asked yet".
  const cache = new IconDataCache<string | null>(ICON_CACHE_LIMIT, iconStringBytes);
  // Separate byte-bounded cache for per-file embedded icons so executable-heavy
  // folders cannot evict ordinary per-type artwork.
  const embeddedCache = new IconDataCache<string | null>(EMBEDDED_ICON_CACHE_LIMIT, iconStringBytes);
  let catalog: Catalog | undefined;
  let loading = false;
  let failed = false;
  let disposed = false;
  let scope: string | undefined;
  let revision = 0;
  // Pixels every cached image was drawn for; undefined means the catalog's own.
  let sizePx: number | undefined;
  let requests: FileTypeRequest[] = [];
  let offset = 0;
  let embeddedContext: EmbeddedWindowContext | undefined;
  let embeddedRequests: EmbeddedIconRequest[] = [];
  let embeddedOffset = 0;
  const art = new IconDataCache<FileTypeArt>(ICON_WINDOW_LIMIT, value => iconStringBytes(value.src));
  const embeddedArt = new IconDataCache<FileTypeArt>(ICON_WINDOW_LIMIT, value => iconStringBytes(value.src));
  let cancel: (() => void) | undefined;
  // Separate in-flight guards so a slow embedded extraction in a departed
  // folder can never hold back per-type themed icons in the new folder.
  let delivering = false;
  let deliveringEmbedded = false;

  function remember(key: string, src: string | null): void {
    if (!cache.set(key, src)) cache.set(key, null);
  }

  function rememberEmbedded(cacheKey: string, src: string | null): void {
    if (!embeddedCache.set(cacheKey, src)) embeddedCache.set(cacheKey, null);
  }

  function place(key: string): void {
    const src = cache.get(key);
    if (src) art.set(key, { src });
  }

  function placeEmbedded(request: EmbeddedIconRequest): void {
    const src = embeddedCache.get(request.cacheKey);
    if (src) embeddedArt.set(request.key, { src });
  }

  function publishAll(): void {
    const combined = art.snapshot();
    for (const [key, value] of embeddedArt.snapshot()) combined.set(key, value);
    options.publish(combined);
  }

  function hasPendingWork(): boolean {
    return (!delivering && offset < requests.length)
      || (!delivering && !deliveringEmbedded && embeddedOffset < embeddedRequests.length);
  }

  function enqueue(): void {
    if (disposed || failed || loading || cancel || !hasPendingWork()) return;
    const requestedRevision = revision;
    cancel = schedule(() => {
      if (disposed || requestedRevision !== revision) return;
      cancel = undefined;
      if (!catalog) {
        loading = true;
        // The callback always uses the latest window. Navigation while this is
        // pending replaces the requests without attaching more promise
        // continuations.
        void load().then((loaded) => {
          loading = false;
          if (disposed) return;
          catalog = loaded;
          enqueue();
        }, () => {
          loading = false;
          failed = true;
        });
        return;
      }
      if (!delivering && offset < requests.length) {
        const end = Math.min(offset + ICON_BATCH_SIZE, requests.length);
        const batch = requests.slice(offset, end);
        offset = end;
        // Resident types were placed with the window. Rows whose type is asked
        // for here show Quickthorn's own artwork until the answer arrives.
        const wanted = batch.filter((request) => !cache.has(request.key));
        const resolveThemed = catalog.resolveThemed;
        if (!resolveThemed || wanted.length === 0) {
          for (const request of batch) place(request.key);
          publishAll();
          enqueue();
          return;
        }
        delivering = true;
        const askedPx = sizePx;
        // Whatever the theme answers is remembered, because the answer is true
        // of the type whether or not this pane still shows it. Only *publishing*
        // is revision-gated: a delivery that lands after navigation must not
        // repaint the window that replaced it. Both settlements release the
        // in-flight slot and re-enter `enqueue`, so a navigation that happened
        // mid-delivery resumes here rather than waiting for another window.
        void resolveThemed(wanted, askedPx).then((themed) => {
          delivering = false;
          if (disposed) return;
          if (askedPx !== sizePx) return enqueue();
          for (const request of wanted) remember(request.key, themed.get(request.key) ?? null);
          if (requestedRevision === revision) {
            for (const request of batch) place(request.key);
            publishAll();
          }
          enqueue();
        }, () => {
          delivering = false;
          if (disposed) return;
          if (askedPx !== sizePx) return enqueue();
          // A theme Quickthorn could not ask is ordinary operation, not an error the
          // user is told about: rows keep Quickthorn's artwork, and the absence is
          // reused while its cache entry remains resident.
          for (const request of wanted) remember(request.key, null);
          enqueue();
        });
        return;
      }
      if (!delivering && !deliveringEmbedded && embeddedOffset < embeddedRequests.length) {
        const end = Math.min(embeddedOffset + EMBEDDED_ICON_BATCH_SIZE, embeddedRequests.length);
        const batch = embeddedRequests.slice(embeddedOffset, end);
        embeddedOffset = end;
        const ctx = embeddedContext;
        const resolveEmbedded = catalog.resolveEmbedded;
        const wanted = batch.filter((request) => !embeddedCache.has(request.cacheKey));
        if (!ctx || !resolveEmbedded || wanted.length === 0) {
          for (const request of batch) placeEmbedded(request);
          if (batch.some((request) => embeddedCache.get(request.cacheKey))) publishAll();
          enqueue();
          return;
        }
        deliveringEmbedded = true;
        const askedPx = sizePx;
        void resolveEmbedded(ctx.tab, ctx.generation, wanted, askedPx).then((resolved) => {
          deliveringEmbedded = false;
          if (disposed) return;
          if (askedPx !== sizePx) return enqueue();
          for (const request of wanted) {
            rememberEmbedded(request.cacheKey, resolved.get(request.key) ?? null);
          }
          if (requestedRevision === revision) {
            let upgraded = false;
            for (const request of wanted) {
              if (embeddedCache.get(request.cacheKey)) {
                placeEmbedded(request);
                upgraded = true;
              }
            }
            if (upgraded) publishAll();
          }
          enqueue();
        }, () => {
          deliveringEmbedded = false;
          if (disposed) return;
          if (askedPx !== sizePx) return enqueue();
          for (const request of wanted) rememberEmbedded(request.cacheKey, null);
          enqueue();
        });
      }
    });
  }

  return {
    setWindow(nextScope: string, rows: readonly IconRow[], nextEmbedded?: EmbeddedWindowContext, systemTypes = true, nextSizePx?: number): void {
      if (disposed) return;
      if (nextSizePx !== sizePx) {
        // Images drawn for the old size would be shrunk or stretched.
        sizePx = nextSizePx;
        scope = undefined;
        cache.clear();
        embeddedCache.clear();
      }
      const visible = rows.slice(0, ICON_WINDOW_LIMIT);
      const nextRequests: FileTypeRequest[] = [];
      const seen = new Set<string>();
      const nextEmbeddedRequests: EmbeddedIconRequest[] = [];
      const seenEmbedded = new Set<string>();
      for (const row of visible) {
        const key = systemTypes ? fileTypeKey(row) : "";
        // The first row of a type supplies the name the platform reads; every
        // later row of the same type asks nothing.
        if (key && !seen.has(key)) {
          seen.add(key);
          nextRequests.push({ key, name: row.name, ...(row.is_dir ? { is_dir: true } : {}) });
        }
        if (nextEmbedded) {
          const eKey = embeddedIconKey(row);
          if (eKey && !seenEmbedded.has(eKey)) {
            seenEmbedded.add(eKey);
            const size = row.size ?? 0;
            const mtime = row.mtime ?? null;
            nextEmbeddedRequests.push({
              key: eKey,
              cacheKey: `${nextEmbedded.scopeKey}\u0000${row.name}\u0000${size}\u0000${mtime ?? ""}`,
              name: row.name,
              size,
              mtime,
              ...(row.is_dir ? { is_dir: true } : {}),
            });
          }
        }
      }
      const sameEmbedded = nextEmbedded?.tab === embeddedContext?.tab
        && nextEmbedded?.generation === embeddedContext?.generation
        && nextEmbedded?.scopeKey === embeddedContext?.scopeKey
        && nextEmbeddedRequests.length === embeddedRequests.length
        && nextEmbeddedRequests.every((req, index) => req.cacheKey === embeddedRequests[index]?.cacheKey);
      if (scope === nextScope && sameEmbedded && nextRequests.length === requests.length
        && nextRequests.every((request, index) => request.key === requests[index]?.key)) return;
      cancel?.();
      cancel = undefined;
      revision++;
      scope = nextScope;
      requests = nextRequests;
      offset = 0;
      embeddedContext = nextEmbedded;
      embeddedRequests = nextEmbeddedRequests;
      embeddedOffset = 0;
      art.clear();
      embeddedArt.clear();
      // A refreshed generation may still show resident types or unchanged local
      // allowlisted entries. Keep their images mounted instead of publishing
      // generic fallback until the next scheduled batch.
      for (const request of requests) place(request.key);
      for (const request of embeddedRequests) placeEmbedded(request);
      publishAll();
      enqueue();
    },
    dispose(): void {
      disposed = true;
      revision++;
      cancel?.();
      cancel = undefined;
      requests = [];
      embeddedRequests = [];
      embeddedContext = undefined;
      art.clear();
      embeddedArt.clear();
      cache.clear();
      embeddedCache.clear();
    },
  };
}
