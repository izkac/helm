/** @vitest-environment jsdom */
/** Quick View offers line wrap beside its mode buttons, as F3 does. */
import { render } from "solid-js/web";
import { afterEach, expect, it, vi } from "vitest";
import { createFilePreviewController, type PreviewQueryFn } from "./filePreview";
import { FilePreview } from "./FilePreview.tsx";

let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); });

const byId = (id: string) => document.querySelector<HTMLElement>(`[data-testid="${id}"]`);

async function open(payload: unknown, mode: string) {
  let stored = true;
  const updateWrap = vi.fn(async (value: boolean) => { stored = value; });
  const query = (async () => ({ View: {
    path: "/a.txt", mode, encoding: "utf8", file_size: 4, payload,
  } })) as unknown as PreviewQueryFn;
  const controller = createFilePreviewController({
    source: "quick-view", query, settings: { readWrap: async () => stored, updateWrap },
  });
  controller.setWrap(stored);
  dispose = render(() => FilePreview({ controller, testIdPrefix: "quick-view", focusable: true }), document.body);
  await controller.attach();
  return { updateWrap };
}

it("turns line wrap off for the text on screen and saves the choice", async () => {
  const { updateWrap } = await open({ Text: {
    lines: [{ line_index: 0, byte_offset: 0, text: "text" }], spans: [], indexed_lines: 1, exhausted: true,
  } }, "text");
  const wrap = byId("quick-view-wrap-toggle")!;
  expect(wrap.getAttribute("aria-pressed")).toBe("true");
  expect(byId("quick-view-scroller")!.className).toContain("file-preview__scroller--wrap");

  wrap.click();
  await vi.waitFor(() => expect(wrap.getAttribute("aria-pressed")).toBe("false"));
  expect(updateWrap).toHaveBeenCalledWith(false);
  expect(byId("quick-view-scroller")!.className).not.toContain("file-preview__scroller--wrap");
});

it("leaves the wrap button out where there are no text lines to wrap", async () => {
  await open({ Hex: { rows: [{ offset: 0, hex: "74", ascii: "t" }] } }, "hex");
  expect(byId("quick-view-scroller")).not.toBeNull();
  expect(byId("quick-view-wrap-toggle")).toBeNull();
});
