/** @vitest-environment jsdom */
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { expect, it, vi } from "vitest";
import type { QueryResult, ViewPdfPageArgs } from "../generated/api";
import { RichPreview } from "./DocumentPreview";
import type { FilePreviewController } from "./filePreview";

function raster(page: number, pageCount = 12): QueryResult {
  return { ViewerDocumentPreview: { kind: "pdf", preview: { state: "ready", snapshot: {
    page, page_count: pageCount, width: 100, height: 100, png_base64: "",
  } } } };
}

for (const source of ["view", "quick-view"] as const) {
  it(`scrolls PDFs in ${source}, jumps, and holds only nearby canvases`, async () => {
    const host = document.createElement("div");
    let page = 1;
    const navigatePdf = vi.fn(async (args: ViewPdfPageArgs) => {
      if (args.action === "goto") page = args.page;
    });
    const query = vi.fn(async () => raster(page));
    const controller = { source, navigatePdf, query } as unknown as FilePreviewController;
    const props = { kind: "pdf" as const, path: "fixture.pdf",
      controller, prefix: "test", focusable: true, fallback: vi.fn() };
    const dispose = render(() => createComponent(RichPreview, props), host);
    try {
      const scroller = host.querySelector<HTMLElement>("[data-preview-body]")!;
      Object.defineProperties(scroller, { clientHeight: { value: 100 }, clientWidth: { value: 100 } });
      await vi.waitFor(() => expect(host.querySelectorAll("canvas")).toHaveLength(2));
      const slot = host.querySelector<HTMLElement>('[data-pdf-page="1"]')!;
      const height = Number.parseFloat(slot.style.height);
      expect(height).toBeGreaterThan(0);
      navigatePdf.mockClear();
      const scroll = (page: number) => {
        scroller.scrollTop = (page - 1) * height;
        scroller.dispatchEvent(new Event("scroll", { bubbles: true }));
      };
      const expectWindow = async (pages: number[], active: number) => {
        await vi.waitFor(() => {
          expect(host.textContent).toContain(`Page ${active} of 12`);
          expect(Array.from(host.querySelectorAll("[data-pdf-page]"), (node) => Number(node.getAttribute("data-pdf-page"))))
            .toEqual(pages);
          expect(host.querySelectorAll("canvas")).toHaveLength(pages.length);
        });
      };
      scroll(6);
      await expectWindow([5, 6, 7], 6);
      expect(navigatePdf.mock.calls[0]?.[0]).toMatchObject({ action: "goto", page: 6 });
      navigatePdf.mockClear();
      scroll(2);
      await expectWindow([1, 2, 3], 2);
      expect(navigatePdf.mock.calls[0]?.[0]).toMatchObject({ action: "goto", page: 2 });
      const form = host.querySelector<HTMLFormElement>('[aria-label="PDF page navigation"] form')!;
      form.querySelector("input")!.value = "12";
      form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      await expectWindow([11, 12], 12);
      expect(scroller.scrollTop).toBe(height * 11);
    } finally {
      dispose();
    }
  });
}

it("keeps a failed page in its slot and lets the reader continue to the next page", async () => {
  const host = document.createElement("div");
  document.body.append(host);
  let page = 1;
  const failedReads = vi.fn();
  const controller = {
    source: "view",
    navigatePdf: async (args: ViewPdfPageArgs) => { if (args.action === "goto") page = args.page; },
    query: async () => {
      if (page !== 2) return raster(page, 3);
      failedReads();
      return { ViewerDocumentPreview: { kind: "pdf", preview: {
        state: "fallback", page, page_count: 3, reason: "timed-out",
      } } };
    },
  } as unknown as FilePreviewController;
  const fallback = vi.fn();
  const dispose = render(() => createComponent(RichPreview, {
    kind: "pdf", path: "mixed.pdf", controller, prefix: "test", fallback,
  }), host);
  try {
    await vi.waitFor(() => expect(failedReads).toHaveBeenCalledOnce());
    const next = Array.from(host.querySelectorAll("button")).find((b) => b.getAttribute("aria-label") === "Next page")!;
    next.click();
    expect(host.textContent).toContain("Page 2 of 3");
    expect(fallback).not.toHaveBeenCalled();
    expect(host.querySelector('[data-pdf-page="2"]')?.textContent).toContain("timed-out");
    next.click();
    await vi.waitFor(() => expect(host.querySelector('[data-pdf-page="3"] canvas')).not.toBeNull());
    expect(host.textContent).toContain("Page 3 of 3");
    expect(failedReads).toHaveBeenCalledOnce();
  } finally {
    dispose();
    host.remove();
  }
});

it("drops a pending answer when Quick View changes to another PDF", async () => {
  const host = document.createElement("div");
  const [path, setPath] = createSignal("first.pdf");
  let page = 1;
  const navigatePdf = vi.fn(async (args: ViewPdfPageArgs) => {
    if (args.action === "goto") page = args.page;
  });
  let finishRetired!: (answer: QueryResult) => void;
  const delayed = new Promise<QueryResult>((resolve) => { finishRetired = resolve; });
  const query = vi.fn(() => {
    if (path() === "first.pdf" && page === 2) return delayed;
    return Promise.resolve(raster(page, path() === "first.pdf" ? 12 : 3));
  });
  const controller = { source: "quick-view", navigatePdf, query } as unknown as FilePreviewController;
  const fallback = vi.fn();
  const dispose = render(() => createComponent(RichPreview, {
    kind: "pdf", get path() { return path(); }, controller, prefix: "test", fallback,
  }), host);
  try {
    await vi.waitFor(() => expect(query).toHaveBeenCalledTimes(2));
    const oldScroller = host.querySelector("[data-preview-body]");
    setPath("replacement.pdf");
    await vi.waitFor(() => expect(host.textContent).toContain("Page 1 of 3"));
    finishRetired({ ViewerDocumentPreview: { kind: "pdf", preview: {
      state: "fallback", page: 2, page_count: 12, reason: "corrupt",
    } } });
    await vi.waitFor(() => expect(host.querySelectorAll("canvas")).toHaveLength(2));
    expect(host.querySelector("[data-preview-body]")).not.toBe(oldScroller);
    expect(fallback).not.toHaveBeenCalled();
    expect(host.querySelector('canvas[aria-label="PDF page 2 of 12"]')).toBeNull();
  } finally {
    dispose();
  }
});
