/**
 * Shared file-preview controller — one engine for the F3 viewer window and
 * the Ctrl+Q quick-view pane (first-class-file-preview).
 *
 * Pure state machine over injected query/dispatch: virtualized bounded
 * windows (the scroller's arithmetic is `panel/window.ts`, reused with the
 * preview's own row height), span-to-segment mapping for syntax rendering,
 * and the fetch discipline this codebase has learned the hard way:
 *
 * - `subscribe()` notifications on every commit — a background landing that
 *   does not repaint is how the find footer froze;
 * - single-flight fetching with ONE queued trailing rerun that re-reads the
 *   latest viewport when it runs — per-event fetches + latest-wins guards
 *   livelocked the pane under bursts;
 * - a generation guard keyed to (attach/mode/reload) so a stale window —
 *   an earlier file, a superseded mode — is never presented.
 */
import type {
  ApiErrorKind,
  DetectedEncoding,
  Query,
  QueryResult,
  QuickViewFolderSummary,
  ResolvedViewerMode,
  ViewHexRow,
  ViewImageInfo,
  ViewMatchSpan,
  ViewNavigationState,
  ViewResult,
  ViewSearchArgs,
  ViewSearchNavigateArgs,
  ViewSearchState,
  ViewSyntaxKind,
  ViewSyntaxSpan,
  ViewTargetArgs,
  ViewTextLine,
  ViewGotoLineArgs,
  ViewPdfPageArgs,
  ViewerDocumentKind,
} from "../generated/api";
import { ArchivePasswordCancelled, type WithArchivePassword } from "../keys/archivePasswords";
import { needsRefetch, windowFor, type Viewport, type WindowRequest } from "../panel/window";

export type PreviewQueryFn = (q: Query) => Promise<QueryResult>;

export type PreviewCommandId =
  | "view.search"
  | "view.search_next"
  | "view.search_previous"
  | "view.search_clear"
  | "view.goto_line"
  | "view.set_mode"
  | "view.pdf_page"
  | "file.open_system";

/** Wire args for `file.open_system` (quickthorn-core `FileOpenSystemArgs`: path optional, omitted → cursor entry). */
export interface FileOpenSystemArgs {
  path?: string;
}

export type PreviewCommandArgs =
  | ViewSearchArgs
  | ViewSearchNavigateArgs
  | ViewTargetArgs
  | ViewGotoLineArgs
  | ViewPdfPageArgs
  | { target: PreviewSourceKind; mode: PreviewMode }
  | FileOpenSystemArgs;

export type PreviewExecuteFn = (
  id: PreviewCommandId,
  args: PreviewCommandArgs,
) => Promise<unknown>;

export interface PreviewSettingsOperations {
  readWrap: () => Promise<boolean>;
  updateWrap: (value: boolean) => Promise<void>;
}

/** Which core session this preview renders. */
export type PreviewSourceKind = "view" | "quick-view";
export type PreviewMode = "auto" | "text" | "hex" | "image";

/** Bytes per hex row on the wire (core hex window formatting). */
export const HEX_ROW_BYTES = 16;

/** First window fetched on attach, before any viewport geometry exists. */
const FIRST_WINDOW: WindowRequest = { offset: 0, len: 100 };

/** Trailing debounce for cursor-follow reloads (quick-view). */
export const PREVIEW_RELOAD_DEBOUNCE_MS = 120;

/** Slow enough not to flood the gateway, quick enough for visible progress. */
export const PREVIEW_SEARCH_POLL_MS = 80;

/** Map a preview syntax segment to its semantic CSS token classes. */
export function segmentClasses(segment: PreviewSegment): Record<string, boolean> {
  return {
    "file-preview__seg--keyword": segment.kind === "keyword",
    "file-preview__seg--comment": segment.kind === "comment",
    "file-preview__seg--string": segment.kind === "string",
    "file-preview__seg--number": segment.kind === "number",
    "file-preview__seg--key": segment.kind === "key",
    "file-preview__seg--type": segment.kind === "type",
    "file-preview__seg--operator": segment.kind === "operator",
  };
}

/** One styled run within a rendered text line. */
export interface PreviewSegment {
  text: string;
  kind: "plain" | ViewSyntaxKind;
  match?: "match" | "active";
}

export interface PreviewTextRow {
  lineIndex: number;
  segments: PreviewSegment[];
}

export interface FilePreviewSnapshot {
  path: string | null;
  mode: ResolvedViewerMode | null;
  encoding: DetectedEncoding | null;
  fileSize: number | null;
  /** Rendered text rows for the held window (text mode). */
  textRows: PreviewTextRow[] | null;
  /** Rendered hex rows for the held window (hex mode). */
  hexRows: ViewHexRow[] | null;
  imageInfo: ViewImageInfo | null;
  /**
   * Quick view on a folder (UX-28): core's bounded folder summary, shown in
   * place of "Nothing to preview." while `missing`; `null` otherwise.
   */
  folder: QuickViewFolderSummary | null;
  /**
   * Stable system-document kind detected from a curated extension list at
   * session open (`pdf`, `word`, `excel`, `powerpoint`, `opendocument`,
   * `epub`), or `null` outside that list. Drives the document info card
   * (`showsDocumentCard`) when the mode was auto-resolved.
   */
  documentKind: string | null;
  /**
   * Core-advertised rich preview kind when `Query::ViewerDocumentPreview` is
   * available (`markdown`, `pdf`, `key-value`, `formatted-text`), or `null`.
   */
  richPreview?: ViewerDocumentKind | null;
  /**
   * True when the current viewer uses an explicit mode or has just
   * navigated to a source line. Suppresses rich previews and document cards.
   */
  modeExplicit: boolean;
  /** The held window's request (offset/len in rows) — placement anchor. */
  held: WindowRequest | null;
  /**
   * Rows the scroll surface represents: the indexed prefix for text (grows
   * as reads extend the index), exact `ceil(file_size / 16)` for hex.
   */
  totalRows: number;
  /** Text indexing finished — `totalRows` is the exact line count. */
  exhausted: boolean;
  /** Window position over the file, 0..1, from byte offsets; null unknown. */
  position: number | null;
  wrap: boolean;
  wrapSaving: boolean;
  wrapError: string | null;
  wrapErrorKind: ApiErrorKind | null;
  barMode: "closed" | "search" | "goto";
  /** Increments for each explicit open so an already-visible bar re-focuses. */
  barFocusRevision: number;
  searchDraft: string;
  matchCase: boolean;
  regex: boolean;
  /** Search Next/Previous continue past the end/start of the file (UX-27). */
  searchWrap: boolean;
  gotoDraft: string;
  search: ViewSearchState | null;
  searchError: string | null;
  searchErrorKind: ApiErrorKind | null;
  loading: boolean;
  /** No session to render (fresh surface, directory cursor, …). */
  missing: boolean;
  error: string | null;
  errorKind: ApiErrorKind | null;
}

export interface FilePreviewController {
  snapshot: () => FilePreviewSnapshot;
  subscribe: (listener: () => void) => () => void;
  /** (Re)load from row zero under a fresh generation. */
  attach: () => Promise<void>;
  query: PreviewQueryFn;
  source: PreviewSourceKind;
  requestMode: (mode: PreviewMode) => Promise<void>;
  navigatePdf: (args: ViewPdfPageArgs) => Promise<unknown>;
  /** Debounced attach — cursor-follow bursts collapse to one reload. */
  attachDebounced: () => void;
  /** Quietly refresh a counting quick-view folder summary in place without flipping loading/missing. */
  refreshFolderSummary: () => Promise<void>;
  /**
   * Quietly re-check a missing quick-view session (e.g. after a restored
   * listing finishes streaming) without flipping `loading` or `missing`, so
   * "Nothing to preview." never flickers.
   */
  refreshMissing: () => Promise<void>;
  /** The scroller moved / resized: fetch the window it needs, coalesced. */
  ensureWindow: (viewport: Viewport) => void;
  openSearch: () => void | Promise<void>;
  openGoto: () => void | Promise<void>;
  closeBar: () => void;
  setSearchDraft: (needle: string) => void;
  setMatchCase: (matchCase: boolean) => void;
  setRegex: (regex: boolean) => void;
  setSearchWrap: (searchWrap: boolean) => void;
  setGotoDraft: (line: string) => void;
  startSearch: () => Promise<void>;
  nextMatch: () => Promise<void>;
  previousMatch: () => Promise<void>;
  clearSearch: () => Promise<void>;
  gotoLine: (line: number) => Promise<void>;
  /** Returns a navigation target once, after its bounded window has landed. */
  takePendingScroll: () => { revision: number; line: number } | null;
  initializeWrap: () => Promise<void>;
  setWrapPersisted: (wrap: boolean) => Promise<void>;
  setWrap: (wrap: boolean) => void;
  /** Record whether the current session's mode was explicitly requested
   *  (vs auto-resolved) — the document-card / hex-rows presentation split.
   *  Callers set this AFTER an `attach()` that followed `view.set_mode`
   *  lands (attach itself resets the flag to `false`, matching a fresh
   *  auto-resolved open). */
  setModeExplicit: (explicit: boolean) => void;
  /** Dispatch `file.open_system` for the currently viewed path (document
   *  card's "Open in system viewer" action) through the injected executor —
   *  the same production command path other preview actions use. Rejects
   *  when no executor was wired, same as the search commands above. */
  openInSystemViewer: () => Promise<unknown>;
  /** Drop timers; safe to call on unmount. */
  dispose: () => void;
}

/** Document-kind → user-facing label (design.md's curated list). Unknown
 *  kinds (a stable identifier core adds later, or one this snapshot
 *  predates) fall back to a generic label rather than the raw identifier. */
const DOCUMENT_KIND_LABELS: Record<string, string> = {
  pdf: "PDF document",
  word: "Word document",
  excel: "Excel spreadsheet",
  powerpoint: "PowerPoint presentation",
  opendocument: "OpenDocument file",
  epub: "EPUB e-book",
};

/** User-facing label for a `document_kind` value. */
export function documentKindLabel(kind: string): string {
  return DOCUMENT_KIND_LABELS[kind] ?? "Document file";
}

/**
 * True when the preview should present the document info card instead of
 * hex rows: a document kind was detected AND the session's mode was
 * auto-resolved (design.md — explicit `view.set_mode hex` still wins).
 */
export function showsDocumentCard(snapshot: FilePreviewSnapshot): boolean {
  return snapshot.documentKind != null && !snapshot.modeExplicit;
}

/** Shared Enter/button rule: changed criteria restart, landed criteria navigate. */
export function activatePreviewSearch(
  controller: FilePreviewController,
  direction: "next" | "previous",
): Promise<void> {
  const snapshot = controller.snapshot();
  if (snapshot.search?.phase === "searching") return Promise.resolve();
  const landedCriteria =
    snapshot.search != null &&
    snapshot.search.criteria.needle === snapshot.searchDraft &&
    snapshot.search.criteria.match_case === snapshot.matchCase &&
    (snapshot.search.criteria.regex ?? false) === snapshot.regex;
  if (!landedCriteria) return controller.startSearch();
  return direction === "previous" ? controller.previousMatch() : controller.nextMatch();
}

function sameFolderSummary(
  a: QuickViewFolderSummary | null,
  b: QuickViewFolderSummary | null,
): boolean {
  if (a === b) return true;
  if (a == null || b == null) return false;
  return (
    a.path === b.path &&
    a.files === b.files &&
    a.folders === b.folders &&
    a.total_bytes === b.total_bytes &&
    a.state === b.state
  );
}

function emptySnapshot(wrap: boolean): FilePreviewSnapshot {
  return {
    path: null,
    mode: null,
    encoding: null,
    fileSize: null,
    textRows: null,
    hexRows: null,
    imageInfo: null,
    folder: null,
    documentKind: null,
    richPreview: null,
    modeExplicit: false,
    held: null,
    totalRows: 0,
    exhausted: false,
    position: null,
    wrap,
    wrapSaving: false,
    wrapError: null,
    wrapErrorKind: null,
    barMode: "closed",
    barFocusRevision: 0,
    searchDraft: "",
    matchCase: false,
    regex: false,
    searchWrap: true,
    gotoDraft: "",
    search: null,
    searchError: null,
    searchErrorKind: null,
    loading: false,
    missing: false,
    error: null,
    errorKind: null,
  };
}

/** Core's "nothing to preview" refusals, raw or CoreError-wrapped. */
function missingSessionKind(err: unknown): boolean {
  const kind =
    typeof err === "object" && err !== null
      ? ((err as { kind?: unknown }).kind ??
        (err as { api?: { kind?: unknown } | null }).api?.kind)
      : undefined;
  return (
    kind === "NoViewerSession" || kind === "NoFindSession" || kind === "QuickViewDisabled"
  );
}

function errorText(err: unknown): { message: string; kind: ApiErrorKind | null } {
  if (typeof err === "object" && err !== null) {
    const api = (err as { api?: { kind?: ApiErrorKind; reason?: unknown } | null }).api;
    if (api?.reason != null) {
      return { message: String(api.reason), kind: api.kind ?? null };
    }
    if ("reason" in err) {
      const raw = err as { reason: unknown; kind?: ApiErrorKind };
      return { message: String(raw.reason), kind: raw.kind ?? null };
    }
  }
  if (err instanceof Error) return { message: err.message, kind: null };
  return { message: String(err), kind: null };
}

/**
 * Split one window's lines into styled segments from its concatenated-text
 * spans. Span offsets index the window text joined with `\n`; anything not
 * covered by a span renders plain. Exported for direct unit testing.
 */
export function segmentWindowLines(
  lines: ViewTextLine[],
  spans: ViewSyntaxSpan[],
  matchSpans: ViewMatchSpan[] = [],
): PreviewTextRow[] {
  // Line start offsets within the concatenated text.
  const starts: number[] = [];
  let cursor = 0;
  for (const line of lines) {
    starts.push(cursor);
    cursor += line.text.length + 1; // '\n'
  }
  const ordered = [...spans].sort((a, b) => a.start - b.start);

  return lines.map((line, i) => {
    const lineStart = starts[i]!;
    const lineEnd = lineStart + line.text.length;
    const localSyntax = ordered
      .map((span) => ({
        start: Math.max(span.start, lineStart) - lineStart,
        end: Math.min(span.end, lineEnd) - lineStart,
        kind: span.kind,
      }))
      .filter((span) => span.end > span.start);
    const localMatches = matchSpans
      .filter((span) => Number(span.line_index) === Number(line.line_index))
      .map((span) => ({
        start: utf8ByteToJsIndex(line.text, Number(span.byte_start)),
        end: utf8ByteToJsIndex(line.text, Number(span.byte_end)),
        active: span.active,
      }))
      .filter((span) => span.end > span.start);
    const boundaries = new Set<number>([0, line.text.length]);
    for (const span of localSyntax) {
      boundaries.add(span.start);
      boundaries.add(span.end);
    }
    for (const span of localMatches) {
      boundaries.add(span.start);
      boundaries.add(span.end);
    }
    const points = [...boundaries].sort((a, b) => a - b);
    const segments: PreviewSegment[] = [];
    for (let point = 0; point < points.length - 1; point += 1) {
      const start = points[point]!;
      const end = points[point + 1]!;
      if (end <= start) continue;
      const syntax = localSyntax.find((span) => span.start <= start && span.end >= end);
      const matching = localMatches.filter((span) => span.start <= start && span.end >= end);
      const match = matching.some((span) => span.active)
        ? "active"
        : matching.length > 0
          ? "match"
          : undefined;
      segments.push({
        text: line.text.slice(start, end),
        kind: syntax?.kind ?? "plain",
        ...(match === undefined ? {} : { match }),
      });
    }
    if (segments.length === 0) segments.push({ text: "", kind: "plain" });
    return { lineIndex: Number(line.line_index), segments };
  });
}

/** Map a UTF-8 byte boundary from core to a JavaScript UTF-16 string index. */
export function utf8ByteToJsIndex(text: string, byteOffset: number): number {
  const target = Math.max(0, byteOffset);
  let bytes = 0;
  let index = 0;
  for (const character of text) {
    const codePoint = character.codePointAt(0)!;
    const width =
      codePoint <= 0x7f ? 1 : codePoint <= 0x7ff ? 2 : codePoint <= 0xffff ? 3 : 4;
    if (bytes + width > target) break;
    bytes += width;
    index += character.length;
  }
  return index;
}

export function parseGotoLine(value: string): { line: number } | { error: string } {
  const trimmed = value.trim();
  if (!/^\d+$/.test(trimmed)) return { error: "Enter a positive whole line number." };
  const line = Number(trimmed);
  return Number.isSafeInteger(line) && line > 0
    ? { line }
    : { error: "Enter a positive whole line number." };
}

function viewPosition(firstByte: number | undefined, fileSize: number): number | null {
  return firstByte != null && fileSize > 0 ? Number(firstByte) / fileSize : null;
}

function applyView(
  view: ViewResult,
  request: WindowRequest,
  previous: FilePreviewSnapshot,
): FilePreviewSnapshot {
  const base: FilePreviewSnapshot = {
    ...previous,
    path: view.path,
    mode: view.mode,
    encoding: view.encoding ?? null,
    fileSize: view.file_size,
    documentKind: view.document_kind ?? null,
    richPreview: view.rich_preview ?? null,
    folder: null,
    held: request,
    loading: false,
    missing: false,
    error: null,
    errorKind: null,
    search: view.search ?? null,
    searchError: view.search?.failure?.reason ?? null,
    searchErrorKind: view.search?.failure?.kind ?? null,
  };
  if ("Text" in view.payload) {
    const window = view.payload.Text;
    return {
      ...base,
      textRows: segmentWindowLines(window.lines, window.spans, window.match_spans ?? []),
      hexRows: null,
      imageInfo: null,
      totalRows: Number(window.indexed_lines),
      exhausted: window.exhausted,
      position: viewPosition(window.lines[0]?.byte_offset, view.file_size),
    };
  }
  if ("Hex" in view.payload) {
    const window = view.payload.Hex;
    return {
      ...base,
      textRows: null,
      hexRows: window.rows,
      imageInfo: null,
      totalRows: Math.ceil(view.file_size / HEX_ROW_BYTES),
      exhausted: true,
      position: viewPosition(window.rows[0]?.offset, view.file_size),
    };
  }
  return {
    ...base,
    textRows: null,
    hexRows: null,
    imageInfo: view.payload.Image,
    totalRows: 0,
    exhausted: true,
    position: null,
  };
}

function clearSearchPresentation(state: FilePreviewSnapshot): FilePreviewSnapshot {
  return {
    ...state,
    textRows:
      state.textRows?.map((row) => ({
        ...row,
        segments: row.segments.map(({ match: _match, ...segment }) => segment),
      })) ?? null,
    search: null,
    searchError: null,
    searchErrorKind: null,
  };
}

export function createFilePreviewController(deps: {
  query: PreviewQueryFn;
  withArchivePassword?: WithArchivePassword;
  execute?: PreviewExecuteFn;
  settings?: PreviewSettingsOperations;
  source: PreviewSourceKind;
  debounceMs?: number;
  pollMs?: number;
  setTimeout?: typeof setTimeout;
  clearTimeout?: typeof clearTimeout;
}): FilePreviewController {
  const schedule = deps.setTimeout ?? setTimeout;
  const unschedule = deps.clearTimeout ?? clearTimeout;
  const debounceMs = deps.debounceMs ?? PREVIEW_RELOAD_DEBOUNCE_MS;
  const pollMs = deps.pollMs ?? PREVIEW_SEARCH_POLL_MS;

  let state = emptySnapshot(false);
  const listeners = new Set<() => void>();
  let generation = 0;
  let archiveRequest: AbortController | undefined;
  let archivePasswordCancelled = false;

  function retireArchivePrompt() {
    archiveRequest?.abort();
    archiveRequest = undefined;
    archivePasswordCancelled = false;
  }
  // All fetch work is serialized through one promise chain — `fetchActive`
  // is a hint for the coalescing check, but the CHAIN is what guarantees
  // "at most one fetch outstanding" (review F5: a shared boolean had no
  // owner, so an attach finishing while a pump was mid-flight let a second
  // pump start and a stale window repaint over a newer one).
  let chain: Promise<void> = Promise.resolve();
  let fetchActive = false;
  let folderRefreshActive = false;
  let missingRefreshEnqueued = false;
  let missingRefreshQueued = false;
  let queuedViewport: Viewport | null = null;
  // The exact request that last errored. Retrying it automatically is the
  // re-review blocker: an error commit notifies listeners synchronously, the
  // component's effect re-enters ensureWindow, and with the window state
  // reset the SAME request looked needed again — an unbounded fetch loop
  // whenever the failure persisted (e.g. a mount dropping mid-scroll). A
  // retry now requires either a genuinely different window (the viewport
  // moved) or a fresh attach (cursor move / mode switch), so a persistent
  // failure costs one query per real user action.
  let erroredRequest: WindowRequest | null = null;
  let debounceTimer: ReturnType<typeof setTimeout> | null = null;
  let pollTimer: ReturnType<typeof setTimeout> | null = null;
  let lastNavigationRevision = -1;
  let lastNavigationPath: string | null = null;
  let navigationRequest: WindowRequest | null = null;
  let navigationLanding: ViewNavigationState | null = null;
  let pendingScroll: { revision: number; line: number } | null = null;
  let wrapWriteGeneration = 0;

  function cancelPoll(): void {
    if (pollTimer != null) {
      unschedule(pollTimer);
      pollTimer = null;
    }
  }

  function isErroredRequest(request: WindowRequest): boolean {
    return (
      erroredRequest != null &&
      erroredRequest.offset === request.offset &&
      erroredRequest.len === request.len
    );
  }

  function commit(next: FilePreviewSnapshot): void {
    state = next;
    for (const listener of listeners) listener();
  }

  /** Quick view only: the folder summary when the cursor is on a folder. */
  async function folderSummary(): Promise<QuickViewFolderSummary | null> {
    if (deps.source !== "quick-view") return null;
    try {
      const result = await deps.query("QuickViewFolder");
      return "QuickViewFolder" in result ? result.QuickViewFolder : null;
    } catch {
      return null;
    }
  }

  /**
   * Quietly poll `QuickViewFolder` while a folder summary is still `counting`,
   * updating counts in place without flipping `loading` or `missing` so the
   * card never flickers or unmounts.
   */
  async function refreshFolderSummary(): Promise<void> {
    if (folderRefreshActive || fetchActive) return;
    if (!state.missing || state.folder == null) return;
    const gen = generation;
    folderRefreshActive = true;
    try {
      const folder = await folderSummary();
      if (gen !== generation || !state.missing) return;
      if (sameFolderSummary(state.folder, folder)) return;
      commit({ ...state, folder });
    } finally {
      folderRefreshActive = false;
    }
  }

  function windowQuery(request: WindowRequest): Query {
    const args = { offset: request.offset, len: request.len };
    return deps.source === "view" ? { View: args } : { QuickView: args };
  }

  async function fetchOnce(request: WindowRequest, gen: number, quiet = false): Promise<void> {
    try {
      const read = () => deps.query(windowQuery(request));
      const result = archiveRequest && deps.withArchivePassword
        ? await deps.withArchivePassword(read, archiveRequest.signal)
        : await read();
      if (gen !== generation) return;
      if (!("View" in result)) {
        throw new Error(`expected a View result, got ${Object.keys(result)[0]}`);
      }
      const navigation = result.View.navigation ?? null;
      const newNavigation =
        navigation != null &&
        (result.View.path !== lastNavigationPath || navigation.revision > lastNavigationRevision);
      if (newNavigation) {
        lastNavigationPath = result.View.path;
        lastNavigationRevision = navigation.revision;
        navigationLanding = navigation;
        const len = Math.max(1, request.len || FIRST_WINDOW.len);
        navigationRequest = {
          offset: Math.max(0, Number(navigation.target_line) - Math.floor(len / 2)),
          len,
        };
      }
      if (
        navigationLanding != null &&
        Number(navigationLanding.target_line) >= request.offset &&
        Number(navigationLanding.target_line) < request.offset + request.len
      ) {
        pendingScroll = {
          revision: Number(navigationLanding.revision),
          line: Number(navigationLanding.target_line),
        };
        navigationLanding = null;
        navigationRequest = null;
      }
      erroredRequest = null;
      const snapshot = applyView(result.View, request, state);
      commit(newNavigation ? { ...snapshot, modeExplicit: true } : snapshot);
    } catch (err) {
      if (gen !== generation) return;
      if (err instanceof ArchivePasswordCancelled) {
        archivePasswordCancelled = true;
        commit({ ...emptySnapshot(state.wrap), error: err.message });
        return;
      }
      if (missingSessionKind(err)) {
        erroredRequest = null;
        const folder = await folderSummary();
        if (gen !== generation) return;
        if (quiet && state.missing && sameFolderSummary(state.folder, folder)) return;
        commit({
          ...emptySnapshot(state.wrap),
          folder,
          barMode: state.barMode,
          barFocusRevision: state.barFocusRevision,
          searchDraft: state.searchDraft,
          matchCase: state.matchCase,
          searchWrap: state.searchWrap,
          gotoDraft: state.gotoDraft,
          wrapSaving: state.wrapSaving,
          wrapError: state.wrapError,
          wrapErrorKind: state.wrapErrorKind,
          missing: true,
        });
        return;
      }
      // Keep the held window and rows: the banner overlays what was on
      // screen, and — critically — the preserved geometry is what lets the
      // synchronous repaint→ensureWindow re-entry conclude "already covered"
      // instead of refetching the reset state forever.
      erroredRequest = request;
      const { message, kind } = errorText(err);
      if (state.search?.phase === "searching") {
        commit({
          ...state,
          search: { ...state.search, phase: "failed" },
          searchError: message,
          searchErrorKind: kind,
        });
      } else {
        // Never the previous file's lines: nothing of this one was read.
        const held = kind === "OnlineOnly" ? emptySnapshot(state.wrap) : state;
        commit({ ...held, error: message, errorKind: kind });
      }
    }
  }

  /**
   * Serialized worker: every job runs on the chain, so no two fetches can
   * ever be outstanding together. Within a job, one queued trailing rerun
   * serves the latest viewport; a superseded generation exits immediately
   * (its landings already drop on the gen guard in fetchOnce).
   */
  function enqueue(first: WindowRequest, gen: number, initialQuiet = false): Promise<void> {
    const run = chain.then(async () => {
      if (gen !== generation) return;
      if (initialQuiet) {
        missingRefreshEnqueued = false;
        if (!state.missing || state.folder != null || archivePasswordCancelled) return;
      }
      fetchActive = true;
      try {
        let request: WindowRequest | null = first;
        let quiet = initialQuiet;
        while (request != null && gen === generation) {
          if (quiet) missingRefreshQueued = false;
          await fetchOnce(request, gen, quiet);
          quiet = false;
          if (gen !== generation || archivePasswordCancelled) return;
          if (navigationRequest != null) {
            request = navigationRequest;
            navigationRequest = null;
            continue;
          }
          if (missingRefreshQueued) {
            missingRefreshQueued = false;
            if (state.missing && state.folder == null) {
              request = FIRST_WINDOW;
              quiet = true;
              continue;
            }
          }
          const viewport = queuedViewport;
          queuedViewport = null;
          const next =
            viewport != null && needsRefetch(viewport, state.totalRows, state.held)
              ? windowFor(viewport, state.totalRows)
              : null;
          request = next != null && isErroredRequest(next) ? null : next;
        }
      } finally {
        fetchActive = false;
      }
    });
    chain = run.then(
      () => undefined,
      () => undefined,
    );
    return run;
  }

  async function refreshMissing(): Promise<void> {
    if (archivePasswordCancelled) return;
    if (fetchActive || missingRefreshEnqueued) {
      missingRefreshQueued = true;
      return;
    }
    if (!state.missing || state.folder != null) return;
    missingRefreshEnqueued = true;
    await enqueue(FIRST_WINDOW, generation, true);
  }

  async function attach(explicit = false): Promise<void> {
    const gen = ++generation;
    retireArchivePrompt();
    if (deps.source === "quick-view" && deps.withArchivePassword) archiveRequest = new AbortController();
    cancelPoll();
    missingRefreshEnqueued = false;
    missingRefreshQueued = false;
    queuedViewport = null;
    erroredRequest = null;
    navigationRequest = null;
    navigationLanding = null;
    pendingScroll = null;
    commit({
      ...clearSearchPresentation(state),
      loading: true,
      error: null,
      errorKind: null,
      missing: false,
      // Start with this attachment's mode. A source-line target can force
      // raw text when its window arrives.
      modeExplicit: explicit,
    });
    await enqueue(FIRST_WINDOW, gen);
    if (gen === generation && state.loading) {
      commit({ ...state, loading: false });
    }
  }

  function attachDebounced(): void {
    // The cursor already points at another quick-view target. Invalidate the
    // old generation now; the debounce delays only the replacement fetch.
    cancelPoll();
    generation += 1;
    retireArchivePrompt();
    missingRefreshEnqueued = false;
    missingRefreshQueued = false;
    queuedViewport = null;
    lastNavigationRevision = -1;
    lastNavigationPath = null;
    navigationRequest = null;
    navigationLanding = null;
    pendingScroll = null;
    commit({ ...clearSearchPresentation(state), loading: true });
    if (debounceTimer != null) unschedule(debounceTimer);
    debounceTimer = schedule(() => {
      debounceTimer = null;
      void attach();
    }, debounceMs);
  }

  function ensureWindow(viewport: Viewport): void {
    // `missing` waits for a session (the pane retries via attach); images
    // have no windows. An ERROR deliberately does not bar scrolling —
    // review F8: a transient failure must be recoverable by the next
    // scroll — but only a DIFFERENT window than the one that errored may
    // retry, or a persistent failure loops through repaint→ensureWindow.
    if (archivePasswordCancelled || state.missing || state.imageInfo != null) return;
    if (fetchActive) {
      queuedViewport = viewport;
      return;
    }
    if (!needsRefetch(viewport, state.totalRows, state.held)) return;
    const request = windowFor(viewport, state.totalRows);
    if (isErroredRequest(request)) return;
    void enqueue(request, generation);
  }

  function executeOrThrow(id: PreviewCommandId, args: PreviewCommandArgs): Promise<unknown> {
    if (deps.execute == null) return Promise.reject(new Error("viewer command executor unavailable"));
    return deps.execute(id, args);
  }

  function currentRequest(): WindowRequest {
    return state.held ?? FIRST_WINDOW;
  }

  function scheduleSearchPoll(gen: number): void {
    cancelPoll();
    if (gen !== generation || state.search?.phase !== "searching") return;
    pollTimer = schedule(() => {
      pollTimer = null;
      void enqueue(currentRequest(), gen).then(() => {
        if (gen === generation && state.search?.phase === "searching") {
          scheduleSearchPoll(gen);
        }
      });
    }, pollMs);
  }

  async function runSearchCommand(
    id: PreviewCommandId,
    args: PreviewCommandArgs,
  ): Promise<void> {
    cancelPoll();
    const gen = ++generation;
    queuedViewport = null;
    navigationRequest = null;
    navigationLanding = null;
    pendingScroll = null;
    commit({ ...state, searchError: null, searchErrorKind: null });
    try {
      await executeOrThrow(id, args);
      if (gen !== generation) return;
      await enqueue(currentRequest(), gen);
      if (gen === generation) scheduleSearchPoll(gen);
    } catch (err) {
      if (gen !== generation) return;
      const { message, kind } = errorText(err);
      commit({ ...state, searchError: message, searchErrorKind: kind });
    }
  }

  const target = deps.source;

  async function initializeWrap(): Promise<void> {
    if (deps.settings == null) return;
    const writeGen = ++wrapWriteGeneration;
    try {
      const stored = await deps.settings.readWrap();
      if (writeGen !== wrapWriteGeneration) return;
      commit({ ...state, wrap: stored, wrapError: null, wrapErrorKind: null });
    } catch (err) {
      if (writeGen !== wrapWriteGeneration) return;
      const { message, kind } = errorText(err);
      commit({ ...state, wrapError: message, wrapErrorKind: kind });
    }
  }

  async function setWrapPersisted(wrap: boolean): Promise<void> {
    if (deps.settings == null) {
      commit({ ...state, wrap });
      return;
    }
    const writeGen = ++wrapWriteGeneration;
    const previous = state.wrap;
    commit({ ...state, wrap, wrapSaving: true, wrapError: null, wrapErrorKind: null });
    try {
      await deps.settings.updateWrap(wrap);
      const stored = await deps.settings.readWrap();
      if (writeGen !== wrapWriteGeneration) return;
      commit({
        ...state,
        wrap: stored,
        wrapSaving: false,
        wrapError: null,
        wrapErrorKind: null,
      });
    } catch (err) {
      if (writeGen !== wrapWriteGeneration) return;
      const { message, kind } = errorText(err);
      commit({
        ...state,
        wrap: previous,
        wrapSaving: false,
        wrapError: message,
        wrapErrorKind: kind,
      });
    }
  }

  function showBar(barMode: "search" | "goto") {
    commit({ ...state, barMode, barFocusRevision: state.barFocusRevision + 1 });
  }

  async function requestMode(mode: PreviewMode, bar?: "search" | "goto"): Promise<void> {
    cancelPoll();
    const gen = ++generation;
    const wasExplicit = state.modeExplicit;
    commit({ ...state, loading: true, modeExplicit: mode !== "auto" });
    try {
      await executeOrThrow("view.set_mode", { target, mode });
      if (gen !== generation) return;
      if (bar) showBar(bar);
      else if (state.documentKind === "pdf" && mode !== "text") commit({ ...state, barMode: "closed" });
      await attach(mode !== "auto");
    } catch (err) {
      if (gen !== generation) return;
      const { message, kind } = errorText(err);
      commit({ ...state, modeExplicit: wasExplicit, loading: false, error: message, errorKind: kind });
    }
  }

  function openTextBar(bar: "search" | "goto") {
    if (state.documentKind === "pdf" && !(state.modeExplicit && state.mode === "text")) {
      return requestMode("text", bar);
    }
    showBar(bar);
  }

  return {
    snapshot: () => ({ ...state }),
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    attach,
    query: deps.query,
    source: target,
    requestMode,
    navigatePdf: (args) => executeOrThrow("view.pdf_page", { ...args, target }),
    attachDebounced,
    refreshFolderSummary,
    refreshMissing,
    ensureWindow,
    openSearch: () => openTextBar("search"),
    openGoto: () => openTextBar("goto"),
    closeBar: () => commit({ ...state, barMode: "closed" }),
    setSearchDraft: (searchDraft) => commit({ ...state, searchDraft }),
    setMatchCase: (matchCase) => commit({ ...state, matchCase }),
    setRegex: (regex) => commit({ ...state, regex }),
    setSearchWrap: (searchWrap) => commit({ ...state, searchWrap }),
    setGotoDraft: (gotoDraft) => commit({ ...state, gotoDraft }),
    startSearch: () =>
      runSearchCommand("view.search", {
        target,
        needle: state.searchDraft,
        match_case: state.matchCase,
        ...(state.regex ? { regex: true } : {}),
      }),
    // `wrap` here is wrap-AROUND search, never the line-wrap display setting.
    nextMatch: () => runSearchCommand("view.search_next", { target, wrap: state.searchWrap }),
    previousMatch: () =>
      runSearchCommand("view.search_previous", { target, wrap: state.searchWrap }),
    clearSearch: () => runSearchCommand("view.search_clear", { target }),
    gotoLine: (line) => runSearchCommand("view.goto_line", { target, line }),
    takePendingScroll: () => {
      const value = pendingScroll;
      pendingScroll = null;
      return value;
    },
    initializeWrap,
    setWrapPersisted,
    setWrap: (wrap) => {
      if (wrap !== state.wrap) commit({ ...state, wrap });
    },
    setModeExplicit: (explicit) => {
      if (explicit !== state.modeExplicit) commit({ ...state, modeExplicit: explicit });
    },
    openInSystemViewer: () =>
      executeOrThrow("file.open_system", { path: state.path ?? undefined }),
    dispose: () => {
      if (debounceTimer != null) {
        unschedule(debounceTimer);
        debounceTimer = null;
      }
      cancelPoll();
      generation += 1;
      missingRefreshEnqueued = false;
      missingRefreshQueued = false;
      retireArchivePrompt();
    },
  };
}
