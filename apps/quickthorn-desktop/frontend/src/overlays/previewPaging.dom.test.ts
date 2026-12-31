/** @vitest-environment jsdom */
/** Previews that load one slice at a time stay readable with the keyboard alone. */
import { createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createFilePreviewController, type FilePreviewController } from "./filePreview";
import { RichPreview } from "./DocumentPreview";
import { QuickViewGitDiff } from "./QuickViewGitDiff";
import { QuickView } from "./QuickViewPane";
import { focusQuickViewReader } from "./quickViewReader";

const { query, dispatch } = vi.hoisted(() => ({ query: vi.fn(), dispatch: vi.fn() }));
vi.mock("../api", () => ({ query }));
vi.mock("../coreCommandGateway", () => ({ dispatch, execute: vi.fn() }));

let dispose: (() => void) | undefined;
beforeEach(() => { query.mockReset(); });
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); });

const byId = (id: string) => document.querySelector<HTMLElement>(`[data-testid="${id}"]`)!;
/** jsdom has no layout: give an element 300px of content in a 100px window. */
function sized(el: HTMLElement, scrollTop: number) {
  for (const [name, value] of Object.entries({ clientHeight: 100, scrollHeight: 300, clientWidth: 100, scrollWidth: 100 }))
    Object.defineProperty(el, name, { value, configurable: true });
  el.scrollTop = scrollTop;
}
function press(el: HTMLElement, key: string) {
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
  el.dispatchEvent(event);
  return event;
}

it("pages a table past its loaded rows and columns, and lands at the end when paging back", async () => {
  const asked: [number, number][] = [];
  const controller = {
    source: "quick-view",
    query: async (q: { ViewerTableWindow: { row_offset: number; column_offset: number } }) => {
      const { row_offset, column_offset } = q.ViewerTableWindow;
      asked.push([row_offset, column_offset]);
      return { ViewerTableWindow: { status: "ready", value: {
        header: null, rows: Array.from({ length: row_offset === 0 ? 64 : 10 }, () => ["x"]),
        row_offset, column_offset, total_columns: 12, exhausted: row_offset > 0,
      } } };
    },
  } as unknown as FilePreviewController;
  dispose = render(() => RichPreview({ kind: "table", path: "/a.csv", controller, prefix: "qv", focusable: true, fallback: vi.fn() }), document.body);
  await vi.waitFor(() => expect(byId("qv-table")).not.toBeNull());
  const scroller = byId("qv-scroller");

  sized(scroller, 0);
  expect(press(scroller, "PageDown").defaultPrevented).toBe(false);
  expect(asked).toEqual([[0, 0]]);

  sized(scroller, 200);
  expect(press(scroller, "PageDown").defaultPrevented).toBe(true);
  await vi.waitFor(() => expect(byId("qv-table").textContent).toContain("65"));

  sized(scroller, 0);
  press(scroller, "PageUp");
  await vi.waitFor(() => expect(asked.at(-1)).toEqual([0, 0]));
  await vi.waitFor(() => expect(scroller.scrollTop).toBe(300));

  press(scroller, "ArrowRight");
  await vi.waitFor(() => expect(asked.at(-1)).toEqual([0, 8]));
});

it("scrolls a Git diff before it loads the next rows", async () => {
  const answer = (offset: number) => ({ QuickViewGitDiff: { kind: "unstaged", available: ["unstaged"], window: {
    session: 5, left: "/a", right: "/a", status: "ready", mode: "text", bytes_read: [4, 4], total_rows: 450,
    hunk_count: 1, window_pending: false, labels: null,
    window: { kind: "text", rows: [{ left: { number: offset + 1, text: "row" }, right: null, hunk: 0 }] },
  } } });
  query.mockImplementation(async (q: { QuickViewGitDiff: { offset: number } }) => answer(q.QuickViewGitDiff.offset));
  dispose = render(() => QuickViewGitDiff({ revision: 0, gitRevision: "", onShown: vi.fn() }), document.body);
  await vi.waitFor(() => expect(byId("quick-view-git-diff")).not.toBeNull());
  const diff = byId("quick-view-git-diff");

  sized(diff, 0);
  expect(press(diff, "PageDown").defaultPrevented).toBe(false);
  expect(diff.textContent).toContain("1row");

  sized(diff, 200);
  expect(press(diff, "PageDown").defaultPrevented).toBe(true);
  await vi.waitFor(() => expect(diff.textContent).toContain("201row"));
  await vi.waitFor(() => expect(diff.scrollTop).toBe(0));
});

it("names the key that reads the preview, then the keys that work inside it", async () => {
  query.mockRejectedValue({ kind: "NoViewerSession", reason: "none" });
  const controller = createFilePreviewController({ source: "quick-view", query });
  const [readKey, setReadKey] = createSignal<string | undefined>("Tab");
  const list = document.createElement("button");
  document.body.append(list);
  dispose = render(() => QuickView({ controller, get readKey() { return readKey(); } }), document.body);
  expect(byId("quick-view-keys").textContent).toBe("Tab Read");
  setReadKey("F12");
  expect(byId("quick-view-keys").textContent).toBe("F12 Read");

  focusQuickViewReader();
  expect(byId("quick-view").classList).toContain("quick-view--focused");
  expect(byId("quick-view-keys").textContent).toBe("N Next P Previous Esc Back");
  list.focus();
  expect(byId("quick-view").classList).not.toContain("quick-view--focused");
  setReadKey(undefined);
  expect(byId("quick-view-keys")).toBeNull();
});

it("returns the keyboard to where it was when full window closes", () => {
  // jsdom has no modal dialogs; only the open state matters here.
  HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) { this.open = true; };
  HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) { this.open = false; };
  query.mockRejectedValue({ kind: "NoViewerSession", reason: "none" });
  const controller = createFilePreviewController({ source: "quick-view", query });
  const list = document.createElement("button");
  document.body.append(list);
  dispose = render(() => QuickView({ controller, onBarClosed: () => list.focus() }), document.body);
  const pane = byId("quick-view");
  const isOpen = () => document.querySelector("dialog")!.open;
  const altEnter = () =>
    pane.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", altKey: true, bubbles: true, cancelable: true }));

  focusQuickViewReader();
  for (const leave of [altEnter, () => press(pane, "Escape")]) {
    altEnter();
    expect(isOpen()).toBe(true);
    leave();
    expect(isOpen()).toBe(false);
    expect(document.activeElement).toBe(pane);
    expect(pane.classList).toContain("quick-view--focused");
  }

  // The shell's shortcut expands from the list by clicking the button for it.
  list.focus();
  byId("quick-view-expand").click();
  expect(isOpen()).toBe(true);
  press(pane, "Escape");
  expect(document.activeElement).toBe(list);
});
