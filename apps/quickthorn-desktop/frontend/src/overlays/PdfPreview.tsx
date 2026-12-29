import { batch, createEffect, createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import type { PdfPageSnapshot } from "../generated/api";
import type { FilePreviewController } from "./filePreview";

import { ReaderNavigation, StepButton } from "./ReaderNavigation";

const PAGE_WIDTH = 960;
const POLL_DELAY = 80;

function PdfCanvas(props: { page: PdfPageSnapshot }) {
  let canvas!: HTMLCanvasElement;
  createEffect(() => {
    const page = props.page;
    canvas.width = page.width;
    canvas.height = page.height;
    const image = new Image();
    image.onload = () => canvas.getContext("2d")?.drawImage(image, 0, 0);
    image.src = "data:image/png;base64," + page.png_base64;
    onCleanup(() => { image.onload = null; });
  });
  return <canvas ref={canvas} role="img" aria-label={`PDF page ${props.page.page} of ${props.page.page_count}`} />;
}

export function PdfPreview(props: {
  controller: FilePreviewController;
  prefix: string;
  focusable?: boolean;
  navigationSlot?: HTMLElement;
  fallback: (message: string | null) => void;
}) {
  let scroller!: HTMLDivElement;
  let dimensions: Pick<PdfPageSnapshot, "width" | "height"> | undefined;
  let direction = 1;
  let requested: number | undefined;
  let inFlight = false;
  let disposed = false;
  let timer: ReturnType<typeof setTimeout> | undefined;

  const [draft, setDraft] = createSignal<string | null>(null);
  const [active, setActive] = createSignal(1);
  const [count, setCount] = createSignal(0);
  const [height, setHeight] = createSignal(1);
  const [cache, setCache] = createSignal(new Map<number, PdfPageSnapshot | string>());
  const pages = createMemo(() => {
    const first = Math.max(1, active() - 1);
    const last = Math.min(count() || 1, active() + 1);
    return Array.from({ length: last - first + 1 }, (_, index) => first + index);
  });
  const pending = () => !cache().has(active());

  function resize() {
    if (!dimensions) return;
    const offset = scroller.scrollTop / height();
    const width = Math.min(scroller.clientWidth, dimensions.width, PAGE_WIDTH);
    // Keep the track stable while pages load. A page must span more than
    // half the viewport so the last page can still become current.
    setHeight(Math.ceil(Math.max(1, scroller.clientHeight * 0.6,
      width * dimensions.height / dimensions.width)));
    scroller.scrollTop = offset * height();
  }

  function nextPage() {
    const page = active();
    return [page, page + direction, page - direction]
      .find((candidate) => pages().includes(candidate) && !cache().has(candidate));
  }

  function remember(page: number, entry: PdfPageSnapshot | string) {
    if (!pages().includes(page)) return;
    setCache((previous) => new Map(previous).set(page, entry));
    if (typeof entry === "string" && count() === 0) props.fallback(entry);
  }

  async function pump() {
    if (disposed || inFlight) return;
    clearTimeout(timer);
    const page = nextPage();
    if (page == null) return;
    inFlight = true;
    let delay = 0;
    try {
      const { source, query, navigatePdf } = props.controller;
      if (requested !== page) {
        await navigatePdf({ target: source, action: "goto", page });
        if (disposed) return;
        requested = page;
        if (nextPage() !== page) return;
      }
      const answer = await query({ ViewerDocumentPreview: { target: source, kind: "pdf" } });
      if (disposed || !pages().includes(page)) return;
      if (!("ViewerDocumentPreview" in answer) || answer.ViewerDocumentPreview.kind !== "pdf") {
        throw new Error("Expected a PDF preview");
      }
      const preview = answer.ViewerDocumentPreview.preview;
      if (preview.state === "loading") {
        if (nextPage() === page) delay = POLL_DELAY;
        return;
      }
      if (preview.state === "fallback") {
        remember(page, `PDF preview unavailable (${preview.reason})`);
        return;
      }
      if (preview.snapshot.page !== page) throw new Error("Unexpected PDF page");
      if (!dimensions) {
        const { width, height } = preview.snapshot;
        dimensions = { width, height };
        resize();
        setCount(preview.snapshot.page_count);
      }
      remember(page, preview.snapshot);
    } catch (error) {
      if (!disposed) remember(page, error instanceof Error ? error.message : String(error));
    } finally {
      inFlight = false;
      if (!disposed && nextPage() != null) timer = setTimeout(() => void pump(), delay);
    }
  }

  onMount(() => {
    const observer = typeof ResizeObserver === "undefined" ? undefined : new ResizeObserver(resize);
    observer?.observe(scroller);
    onCleanup(() => {
      disposed = true;
      clearTimeout(timer);
      observer?.disconnect();
    });
    void pump();
  });

  function activate(page: number) {
    if (page === active() || page < 1 || page > count()) return;
    direction = page > active() ? 1 : -1;
    batch(() => {
      setActive(page);
      setCache((previous) => new Map([...previous].filter(([number]) => pages().includes(number))));
    });
    void pump();
  }

  function scroll() {
    const anchor = scroller.clientHeight / 2;
    activate(Math.min(count(), Math.floor((scroller.scrollTop + anchor) / height()) + 1));
  }

  function jump(page: number) {
    if (!Number.isSafeInteger(page) || page < 1 || page > count()) return;
    activate(page);
    scroller.scrollTop = (page - 1) * height();
  }

  return <>
    <Show when={count() > 0}>
      <ReaderNavigation slot={props.navigationSlot} label="PDF page navigation">
        <StepButton label="Previous page" previous disabled={active() <= 1} action={() => jump(active() - 1)} />
        <form onSubmit={(event) => {
          event.preventDefault();
          const input = event.currentTarget.elements.namedItem("number") as HTMLInputElement;
          jump(input.valueAsNumber);
          scroller.focus();
        }}>
          <input name="number" aria-label="Page" title="Go to page (Enter)" type="number" min="1"
            max={count()} required value={draft() ?? active()}
            onFocus={(event) => { setDraft(event.currentTarget.value); event.currentTarget.select(); }}
            onInput={(event) => setDraft(event.currentTarget.value)}
            onBlur={() => setDraft(null)}
            onKeyDown={(event) => {
              if (event.key !== "Escape") return;
              event.preventDefault();
              event.stopPropagation();
              scroller.focus();
            }} />
          <span aria-hidden="true"> / {count()}</span>
        </form>
        <span class="reader-sr" aria-live="polite">Page {active()} of {count()}</span>
        <StepButton label="Next page" disabled={active() >= count()} action={() => jump(active() + 1)} />
      </ReaderNavigation>
    </Show>
    <div ref={scroller} class="file-preview__scroller file-preview__rich file-preview__pdf"
      data-testid={`${props.prefix}-scroller`} data-preview-body tabindex={props.focusable ? 0 : undefined}
      aria-busy={pending()} onScroll={scroll} style={{ "--pdf-page-width": `${PAGE_WIDTH}px` }}>
      <Show when={count() > 0} fallback={<p role="status">Loading preview...</p>}>
        {/* Only the current page and its neighbors have DOM slots. */}
        <div aria-hidden="true" style={{ height: `${(pages()[0]! - 1) * height()}px` }} />
        <For each={pages()}>{(page) =>
          <div class="file-preview__pdf-page" data-pdf-page={page} style={{ height: `${height()}px` }}>
            <Show when={cache().get(page)} keyed fallback={<div class="file-preview__pdf-placeholder" aria-hidden="true" />}>
              {(entry) => typeof entry === "string" ? <p role="status">{entry}</p> : <PdfCanvas page={entry} />}
            </Show>
          </div>
        }</For>
        <div aria-hidden="true" style={{ height: `${(count() - pages().at(-1)!) * height()}px` }} />
      </Show>
    </div>
  </>;
}
