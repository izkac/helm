/**
 * Shared file-preview surface — the one renderer behind the F3 viewer window
 * and the Ctrl+Q quick-view pane (first-class-file-preview).
 *
 * Presentation only: all fetch discipline lives in `filePreview.ts`. The
 * scroller virtualizes over `snapshot.totalRows` with the surface's own
 * row-height token (`--preview-row-height`), so the scrollbar represents the
 * whole file (the indexed prefix for still-indexing text). Repaints are
 * subscription-driven — no manual ticks.
 *
 * Wrap trade-off (design.md): with wrap ON, rows keep a minimum row height
 * but grow naturally, so deep-scroll geometry is approximate. Whole-file
 * scrollbar precision belongs to the default unwrapped mode.
 */
import { createEffect, createSignal, For, Index, onCleanup, onMount, Show, type JSX } from "solid-js";

import type { QuickViewFolderSummary, ViewImageInfo } from "../generated/api";
import { RichPreview } from "./DocumentPreview";
import { richKind } from "./richPreview";
import { formatBytes } from "../panel/format";
import {
  activatePreviewSearch,
  documentKindLabel,
  parseGotoLine,
  segmentClasses,
  showsDocumentCard,
  type FilePreviewController,
  type FilePreviewSnapshot,
} from "./filePreview";

export interface FilePreviewProps {
  controller: FilePreviewController;
  /** Test-id prefix: `${prefix}-scroller`, `${prefix}-line-<n>`, … */
  testIdPrefix: string;
  /** Modal surface joins the tab order (keyboard scrolling); pane does not. */
  focusable?: boolean;
  richEnabled?: boolean;
  sizeControl?: JSX.Element;
  /** Called after the inline bar closes so its owner can restore surface focus. */
  onBarClosed?: () => void;
}

function readPreviewRowHeight(el: HTMLElement): number {
  const raw = getComputedStyle(el).getPropertyValue("--preview-row-height");
  const parsed = Number.parseFloat(raw);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : 20;
}

function imageMime(format: ViewImageInfo["format"]): string {
  switch (format) {
    case "png":
      return "image/png";
    case "jpeg":
      return "image/jpeg";
    case "gif":
      return "image/gif";
    case "webp":
      return "image/webp";
  }
}

function imageDataUri(info: ViewImageInfo): string | null {
  const bytes = info.preview;
  if (bytes == null || bytes.length === 0) return null;
  const u8 = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  let binary = "";
  for (let i = 0; i < u8.length; i++) {
    binary += String.fromCharCode(u8[i]!);
  }
  return `data:${imageMime(info.format)};base64,${btoa(binary)}`;
}

function searchStatus(snapshot: FilePreviewSnapshot): string | null {
  const search = snapshot.search;
  if (search == null || search.phase === "failed") return null;
  switch (search.phase) {
    case "searching":
      return `Searching… ${formatBytes(search.bytes_scanned)} of ${formatBytes(search.total_bytes)}`;
    case "found":
      return search.wrapped ? "Found (wrapped)." : "Found.";
    case "not-found":
      return "No matches.";
  }
}

/** Last path segment, for the document card's file-name line. */
function basename(path: string | null): string {
  if (path == null) return "";
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts.length > 0 ? parts[parts.length - 1]! : path;
}

export function FilePreview(props: FilePreviewProps) {
  const [tick, setTick] = createSignal(0);
  const [gotoError, setGotoError] = createSignal<string | null>(null);
  const [richFallback, setRichFallback] = createSignal<string | null>(null);
  let navigationSlot: HTMLDivElement | undefined;
  let scroller: HTMLDivElement | undefined;
  let searchInput: HTMLInputElement | undefined;
  let gotoInput: HTMLInputElement | undefined;
  let focusedBarRevision = 0;

  const snap = (): FilePreviewSnapshot => {
    tick();
    return props.controller.snapshot();
  };

  onMount(() => {
    // Subscription only — the controller is OWNED by the parent surface
    // (it created it and may outlive this component behind a <Show>), so
    // disposal is the parent's cleanup, never this renderer's.
    onCleanup(props.controller.subscribe(() => setTick((n) => n + 1)));
    void props.controller.initializeWrap();
  });

  const richDocument = () =>
    props.richEnabled ? richKind(snap().path, snap().documentKind, snap().richPreview) : null;
  const rich = () => {
    const snapshot = snap();
    const kind = richDocument();
    if (snapshot.loading || snapshot.error || snapshot.modeExplicit || richFallback()) return null;
    if (kind !== "pdf" && (snapshot.barMode !== "closed" || snapshot.search)) return null;
    return kind;
  };
  const documentCard = () => !snap().loading && !rich() && showsDocumentCard(snap());

  createEffect(() => {
    if (snap().loading) setRichFallback(null);
  });

  function previewModeKey(event: KeyboardEvent) {
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || (!richDocument() && props.controller.source !== "quick-view")) return;
    if (!(event.target instanceof HTMLElement) || !event.target.hasAttribute("data-preview-body")) return;
    const modes = { a: "auto", h: "hex", t: "text" } as const;
    if (!(event.key === "a" || event.key === "h" || event.key === "t")) return;
    event.preventDefault();
    event.stopPropagation();
    const root = event.currentTarget as HTMLElement;
    void props.controller.requestMode(modes[event.key]).then(() =>
      root.querySelector<HTMLElement>("[data-preview-body]")?.focus()
    );
  }

  function currentViewport() {
    return {
      heightPx: scroller?.clientHeight ?? 0,
      scrollTopPx: scroller?.scrollTop ?? 0,
      rowHeightPx: scroller ? readPreviewRowHeight(scroller) : 20,
    };
  }

  function onScroll() {
    props.controller.ensureWindow(currentViewport());
  }

  // A landed window can shrink/grow totalRows; keep the held window covering
  // the viewport (e.g. the first attach happens before geometry exists).
  createEffect(() => {
    tick();
    const navigation = props.controller.takePendingScroll();
    if (navigation != null && scroller != null) {
      scroller.scrollTop = navigation.line * readPreviewRowHeight(scroller);
    }
    if (scroller != null) props.controller.ensureWindow(currentViewport());
  });

  createEffect(() => {
    const snapshot = snap();
    const mode = snapshot.barMode;
    if (snapshot.barFocusRevision === focusedBarRevision) return;
    focusedBarRevision = snapshot.barFocusRevision;
    if (mode === "search") queueMicrotask(() => searchInput?.focus());
    if (mode === "goto") queueMicrotask(() => gotoInput?.focus());
  });

  const rowHeight = () => (scroller ? readPreviewRowHeight(scroller) : 20);
  const held = () => snap().held;

  function closeBar() {
    setGotoError(null);
    props.controller.closeBar();
    props.onBarClosed?.();
  }

  function submitGoto(event: SubmitEvent) {
    event.preventDefault();
    const parsed = parseGotoLine(snap().gotoDraft);
    if ("error" in parsed) {
      setGotoError(parsed.error);
      return;
    }
    setGotoError(null);
    void props.controller.gotoLine(parsed.line);
  }

  function onSearchKeyDown(event: KeyboardEvent) {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      closeBar();
      return;
    }
    if (event.key !== "Enter") return;
    event.preventDefault();
    void activatePreviewSearch(props.controller, event.shiftKey ? "previous" : "next");
  }

  function onGotoKeyDown(event: KeyboardEvent) {
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    closeBar();
  }

  return (
    <div class="file-preview" onKeyDown={previewModeKey} data-testid={`${props.testIdPrefix}-preview`}>
      <Show when={props.controller.source === "quick-view"}>
        <div class="reader-toolbar">
          <Show when={snap().path && !snap().missing}>
            <div class="viewer-overlay__segmented" role="group" aria-label="Quick view mode">
              <For each={["auto", "text", "hex"] as const}>{(mode) => {
                const selected = () => snap().modeExplicit ? snap().mode === mode : mode === "auto";
                const label = { auto: "Preview", text: "Text", hex: "Hex" }[mode];
                return <button type="button" class="viewer-overlay__segment"
                  classList={{ "viewer-overlay__segment--active": selected() }}
                  aria-pressed={selected()} disabled={snap().loading}
                  title={label + " (" + mode[0]!.toUpperCase() + ")"}
                  onClick={() => void props.controller.requestMode(mode)}>{label}</button>;
              }}</For>
            </div>
          </Show>
          <Show when={!rich() && snap().textRows != null}>
            <div class="viewer-overlay__segmented">
              <button type="button" class="viewer-overlay__segment"
                classList={{ "viewer-overlay__segment--active": snap().wrap }}
                data-testid={`${props.testIdPrefix}-wrap-toggle`}
                aria-pressed={snap().wrap} disabled={snap().wrapSaving}
                title="Wrap long lines"
                onClick={() => void props.controller.setWrapPersisted(!snap().wrap)}>Wrap</button>
            </div>
          </Show>
          <div class="reader-toolbar__navigation" ref={navigationSlot} />
          {props.sizeControl}
        </div>
      </Show>
      <Show when={snap().barMode === "search"}>
        <form
          class="file-preview__toolbar"
          aria-label="Search text"
          onSubmit={(event) => {
            event.preventDefault();
            void props.controller.startSearch();
          }}
        >
          <label class="file-preview__field">
            <span>Search</span>
            <input
              ref={searchInput}
              class="file-preview__input file-preview__input--search"
              data-testid={`${props.testIdPrefix}-search-input`}
              type="text"
              value={snap().searchDraft}
              onInput={(event) => props.controller.setSearchDraft(event.currentTarget.value)}
              onKeyDown={onSearchKeyDown}
              autocomplete="off"
              spellcheck={false}
            />
          </label>
          <label class="file-preview__check">
            <input
              type="checkbox"
              checked={snap().matchCase}
              onChange={(event) => props.controller.setMatchCase(event.currentTarget.checked)}
            />
            Match case
          </label>
          <label class="file-preview__check">
            <input type="checkbox" checked={snap().regex}
              data-testid={`${props.testIdPrefix}-search-regex`}
              onChange={(event) => props.controller.setRegex(event.currentTarget.checked)} />
            Regex
          </label>
          <label class="file-preview__check" title="Continue past the end or start of the file">
            <input
              type="checkbox"
              data-testid={`${props.testIdPrefix}-search-wrap`}
              checked={snap().searchWrap}
              onChange={(event) => props.controller.setSearchWrap(event.currentTarget.checked)}
            />
            Wrap around
          </label>
          <button
            class="file-preview__button"
            type="button"
            disabled={snap().search?.phase === "searching"}
            onClick={() => void activatePreviewSearch(props.controller, "previous")}
          >
            Previous
          </button>
          <button
            class="file-preview__button"
            type="button"
            disabled={snap().search?.phase === "searching"}
            onClick={() => void activatePreviewSearch(props.controller, "next")}
          >
            Next
          </button>
          <button class="file-preview__button" type="button" aria-label="Close search" onClick={closeBar}>
            Close
          </button>
        </form>
      </Show>

      <Show when={snap().barMode === "goto"}>
        <form class="file-preview__toolbar" aria-label="Go to line" onSubmit={submitGoto}>
          <label class="file-preview__field">
            <span>Line</span>
            <input
              ref={gotoInput}
              class="file-preview__input file-preview__input--line"
              data-testid={`${props.testIdPrefix}-goto-input`}
              type="number"
              min="1"
              step="1"
              inputmode="numeric"
              value={snap().gotoDraft}
              aria-invalid={gotoError() != null}
              aria-describedby={gotoError() != null ? `${props.testIdPrefix}-goto-error` : undefined}
              onInput={(event) => props.controller.setGotoDraft(event.currentTarget.value)}
              onKeyDown={onGotoKeyDown}
            />
          </label>
          <button class="file-preview__button" type="submit">Go</button>
          <button class="file-preview__button" type="button" aria-label="Close go to line" onClick={closeBar}>
            Close
          </button>
        </form>
      </Show>

      <Show when={gotoError()}>
        {(text) => <p id={`${props.testIdPrefix}-goto-error`} class="file-preview__error" role="alert">{text()}</p>}
      </Show>

      <Show when={searchStatus(snap())}>
        {(text) => <p class="file-preview__status" role="status">{text()}</p>}
      </Show>

      <Show when={snap().searchError}>
        {(text) => (
          <p class="file-preview__error" role="alert" data-error-kind={snap().searchErrorKind ?? undefined}>
            {text()}
          </p>
        )}
      </Show>

      <Show when={snap().wrapError}>
        {(text) => (
          <p class="file-preview__error" role="alert" data-error-kind={snap().wrapErrorKind ?? undefined}>
            {text()}
          </p>
        )}
      </Show>

      <Show when={snap().error}>
        {(text) => (
          <p
            class="file-preview__error"
            data-testid={`${props.testIdPrefix}-error`}
            role="alert"
            data-error-kind={snap().errorKind ?? undefined}
          >
            {text()}
          </p>
        )}
      </Show>

      <Show when={snap().missing && !snap().error && snap().folder == null}>
        <p class="file-preview__hint" data-testid={`${props.testIdPrefix}-empty`} role="status">
          Nothing to preview.
        </p>
      </Show>

      <Show when={!snap().error ? snap().folder : null}>
        {(folder) => (
          <div class="file-preview__card" data-testid={`${props.testIdPrefix}-folder-summary`}>
            <p class="file-preview__card-kind">Folder</p>
            <p class="file-preview__card-name">{basename(folder().path)}</p>
            <Show
              when={folder().state !== "failed"}
              fallback={<p class="file-preview__card-size" role="status">Could not read this folder.</p>}
            >
              <p class="file-preview__card-size" data-testid={`${props.testIdPrefix}-folder-counts`}>
                {folderCountsLabel(folder())}
              </p>
              <Show when={folderStateLabel(folder())}>
                {(text) => <p class="file-preview__hint" role="status">{text()}</p>}
              </Show>
            </Show>
          </div>
        )}
      </Show>

      <Show when={snap().loading && snap().held == null && snap().folder == null && !snap().error && !snap().missing}>
        <p class="file-preview__hint" role="status">
          Loading…
        </p>
      </Show>

      <Show when={snap().imageInfo}>
        {(infoAcc) => {
          const info = () => infoAcc();
          const uri = () => imageDataUri(info());
          return (
            <Show
              when={uri()}
              fallback={
                <p
                  class="file-preview__hint"
                  data-testid={`${props.testIdPrefix}-image-too-large`}
                  role="status"
                >
                  Image too large for preview ({info().format}, {info().width}×{info().height}).
                </p>
              }
            >
              {(src) => {
                const display = () => imageDisplaySize(info());
                return (
                  <div
                    class="file-preview__image-frame"
                    data-testid={`${props.testIdPrefix}-image-frame`}
                    data-preview-body
                    tabindex={props.focusable ? 0 : undefined}
                  >
                    <img
                      class="file-preview__image"
                      classList={{ "file-preview__image--pixelated": display().pixelated }}
                      data-testid={`${props.testIdPrefix}-image`}
                      alt={`${info().format} ${info().width}×${info().height}`}
                      src={src()}
                      style={{ width: `${display().width}px`, height: `${display().height}px` }}
                    />
                  </div>
                );
              }}
            </Show>
          );
        }}
      </Show>

      <Show when={rich()} keyed>
        {(kind) => <RichPreview kind={kind} path={snap().path} controller={props.controller} prefix={props.testIdPrefix}
          navigationSlot={navigationSlot} focusable={props.focusable} fallback={setRichFallback} />}
      </Show>
      <Show when={richFallback()}>{(message) => <p class="file-preview__status" role="status">{message()}</p>}</Show>
      <Show when={documentCard()}>
        <div class="file-preview__card" data-testid={`${props.testIdPrefix}-document-card`}>
          <p class="file-preview__card-kind">{documentKindLabel(snap().documentKind ?? "")}</p>
          <p class="file-preview__card-name">{basename(snap().path)}</p>
          <Show when={snap().fileSize != null}>
            <p class="file-preview__card-size">{formatBytes(snap().fileSize!)}</p>
          </Show>
          <button
            type="button"
            class="file-preview__button"
            data-testid={`${props.testIdPrefix}-open-system`}
            onClick={() => void props.controller.openInSystemViewer()}
          >
            Open in system viewer
          </button>
        </div>
      </Show>

      <Show when={!snap().loading && !rich() && !documentCard() && (snap().textRows != null || snap().hexRows != null)}>
        <div
          class="file-preview__scroller"
          classList={{ "file-preview__scroller--wrap": snap().wrap }}
          data-testid={`${props.testIdPrefix}-scroller`}
          ref={scroller}
          onScroll={onScroll}
          data-preview-body
          tabindex={props.focusable ? 0 : undefined}
        >
          <div
            class="file-preview__spacer"
            style={{ height: `${snap().totalRows * rowHeight()}px` }}
          >
            <div
              class="file-preview__rows"
              style={{ transform: `translateY(${(held()?.offset ?? 0) * rowHeight()}px)` }}
            >
              <Show when={snap().textRows}>
                {(rows) => (
                  <Index each={rows()}>
                    {(row) => (
                      <div
                        class="file-preview__row"
                        data-testid={`${props.testIdPrefix}-line-${row().lineIndex}`}
                      >
                        <span class="file-preview__gutter" aria-hidden="true">
                          {row().lineIndex + 1}
                        </span>
                        <span class="file-preview__text">
                          <For each={row().segments}>
                            {(segment) => (
                              <Show
                                when={segment.match}
                                fallback={<span classList={segmentClasses(segment)}>{segment.text}</span>}
                              >
                                <mark
                                  class="file-preview__match"
                                  classList={{
                                    ...segmentClasses(segment),
                                    "file-preview__match--active": segment.match === "active",
                                  }}
                                >
                                  {segment.text}
                                </mark>
                              </Show>
                            )}
                          </For>
                        </span>
                      </div>
                    )}
                  </Index>
                )}
              </Show>
              <Show when={snap().hexRows}>
                {(rows) => (
                  <Index each={rows()}>
                    {(row) => (
                      <div
                        class="file-preview__row"
                        data-testid={`${props.testIdPrefix}-hex-${row().offset}`}
                      >
                        <span class="file-preview__gutter" aria-hidden="true">
                          {row().offset.toString(16).padStart(8, "0")}
                        </span>
                        <span class="file-preview__text">{row().hex}</span>
                        <span class="file-preview__ascii">{row().ascii}</span>
                      </div>
                    )}
                  </Index>
                )}
              </Show>
            </div>
          </div>
        </div>
      </Show>
    </div>
  );
}

function plural(count: number, one: string, many: string): string {
  return `${count.toLocaleString()} ${count === 1 ? one : many}`;
}

/** "12 files · 3 folders · 4.2 MB" for a quick-view folder summary. */
export function folderCountsLabel(folder: QuickViewFolderSummary): string {
  return [
    plural(folder.files, "file", "files"),
    plural(folder.folders, "folder", "folders"),
    formatBytes(folder.total_bytes),
  ].join(" · ");
}

/** Progress note under the counts; `null` once the totals are final. */
export function folderStateLabel(folder: QuickViewFolderSummary): string | null {
  switch (folder.state) {
    case "counting":
      return "Counting…";
    case "truncated":
      return "Stopped counting early — totals are a lower bound.";
    case "complete":
    case "failed":
      return null;
  }
}

/** Images whose longer side is below this many CSS px are scaled up. */
const SMALL_IMAGE_TARGET_PX = 256;

/**
 * Display box for an image preview. Tiny images (icons, sprites) are scaled
 * up by a whole factor so their pixels stay crisp (`pixelated`); others keep
 * natural size. CSS `max-width/max-height: 100%` + `object-fit: contain`
 * still fit either into the frame.
 */
export function imageDisplaySize(info: Pick<ViewImageInfo, "width" | "height">): {
  width: number;
  height: number;
  pixelated: boolean;
} {
  const longest = Math.max(info.width, info.height, 1);
  const scale = Math.max(1, Math.floor(SMALL_IMAGE_TARGET_PX / longest));
  return { width: info.width * scale, height: info.height * scale, pixelated: scale > 1 };
}

/**
 * Meta-line helper both surfaces share: "text · utf8 · 1.2 MB · 37%";
 * images read "PNG · 4×4 · 70 B" (no scroll position).
 */
export function previewMetaLabel(snapshot: FilePreviewSnapshot): string {
  const image = snapshot.imageInfo;
  if (image != null) {
    const parts = [image.format.toUpperCase(), `${image.width}×${image.height}`];
    if (snapshot.fileSize != null) parts.push(formatBytes(snapshot.fileSize));
    return parts.join(" · ");
  }
  const parts: string[] = [];
  if (snapshot.mode != null) parts.push(snapshot.mode);
  if (snapshot.encoding != null) parts.push(snapshot.encoding);
  if (snapshot.fileSize != null) parts.push(formatBytes(snapshot.fileSize));
  if (snapshot.position != null) parts.push(`${Math.round(snapshot.position * 100)}%`);
  return parts.join(" · ");
}

