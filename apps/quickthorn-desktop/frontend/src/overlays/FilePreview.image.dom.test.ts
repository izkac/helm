/** @vitest-environment jsdom */
/**
 * UX-07 / UX-27 — the shared preview rendered for real:
 * - a tiny valid PNG is shown scaled up (crisp, on a checkerboard frame),
 *   the frame is the focusable body, and the meta line reads
 *   `PNG · W×H · size` with no stale scroll percentage;
 * - the search bar's checkbox is wrap-AROUND search, independent of the
 *   line-wrap display setting.
 */
import { afterEach, describe, expect, it } from "vitest";
import { render } from "solid-js/web";

import type { ViewResult } from "../generated/api";
import { createFilePreviewController, type FilePreviewController } from "./filePreview";
import { FilePreview, imageDisplaySize, previewMetaLabel } from "./FilePreview.tsx";

const PNG_4X4: number[] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

function textView(): ViewResult {
  return {
    path: "/notes.txt",
    mode: "text",
    encoding: "utf8",
    file_size: 1000,
    payload: {
      Text: {
        lines: [{ line_index: 40, byte_offset: 400, text: "middle" }],
        spans: [],
        exhausted: true,
        indexed_lines: 100,
        match_spans: [],
      },
    },
    navigation: null,
    search: null,
  };
}

function imageView(): ViewResult {
  return {
    path: "/icon.png",
    mode: "image",
    encoding: null,
    file_size: 70,
    payload: { Image: { format: "png", width: 4, height: 4, preview: PNG_4X4 } },
    navigation: null,
    search: null,
  };
}

const disposers: (() => void)[] = [];

afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
});

function mount(controller: FilePreviewController): HTMLElement {
  const host = document.createElement("div");
  document.body.append(host);
  const dispose = render(
    () => FilePreview({ controller, testIdPrefix: "viewer", focusable: true }),
    host,
  );
  disposers.push(() => {
    dispose();
    host.remove();
  });
  return host;
}

describe("image preview (UX-07)", () => {
  it("scales a tiny image up by a whole factor with pixelated rendering", () => {
    expect(imageDisplaySize({ width: 4, height: 4 })).toEqual({
      width: 256,
      height: 256,
      pixelated: true,
    });
    expect(imageDisplaySize({ width: 100, height: 50 })).toEqual({
      width: 200,
      height: 100,
      pixelated: true,
    });
    expect(imageDisplaySize({ width: 1920, height: 1080 })).toEqual({
      width: 1920,
      height: 1080,
      pixelated: false,
    });
  });

  it("renders a 4×4 PNG in a focusable frame and labels it without a percentage", async () => {
    const views = [textView(), imageView()];
    const controller = createFilePreviewController({
      source: "view",
      query: () => Promise.resolve({ View: views.shift()! }),
    });
    await controller.attach();
    expect(controller.snapshot().position).toBeCloseTo(0.4);
    await controller.attach();

    const host = mount(controller);
    const frame = host.querySelector<HTMLElement>('[data-testid="viewer-image-frame"]');
    expect(frame).not.toBeNull();
    expect(frame!.hasAttribute("data-preview-body")).toBe(true);
    expect(frame!.tabIndex).toBe(0);
    const img = host.querySelector<HTMLImageElement>('[data-testid="viewer-image"]');
    expect(img!.src.startsWith("data:image/png;base64,")).toBe(true);
    expect(img!.style.width).toBe("256px");
    expect(img!.classList.contains("file-preview__image--pixelated")).toBe(true);

    expect(controller.snapshot().position).toBeNull();
    expect(previewMetaLabel(controller.snapshot())).toBe("PNG · 4×4 · 70 B");
  });
});

describe("search bar wrap-around (UX-27)", () => {
  it("toggles wrap-around search, sends it with Next, and leaves line wrap alone", async () => {
    const sent: unknown[] = [];
    const controller = createFilePreviewController({
      source: "view",
      query: () => Promise.resolve({ View: textView() }),
      execute: async (id, args) => {
        sent.push({ id, args });
      },
    });
    await controller.attach();
    controller.openSearch();
    const host = mount(controller);

    const box = host.querySelector<HTMLInputElement>('[data-testid="viewer-search-wrap"]');
    expect(box).not.toBeNull();
    expect(box!.checked).toBe(true);
    expect(box!.parentElement!.textContent).toContain("Wrap around");
    const lineWrap = controller.snapshot().wrap;

    box!.click();
    expect(controller.snapshot().searchWrap).toBe(false);
    expect(controller.snapshot().wrap).toBe(lineWrap);

    await controller.nextMatch();
    expect(sent).toContainEqual({
      id: "view.search_next",
      args: expect.objectContaining({ wrap: false }),
    });
  });
});
