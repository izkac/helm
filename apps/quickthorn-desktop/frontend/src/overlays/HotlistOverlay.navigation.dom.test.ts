/** @vitest-environment jsdom */
// 2026-12-14 report: the highlighted favorite left the visible list while arrowing,
// Esc closed the picker over typed text, and a failed open showed nothing.
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { FolderOpenContext, FolderSearchRow, Query } from "../generated/api";

const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn(), invalidated: () => {} }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("../events", () => ({
  onFavoritesInvalidated: async (listener: () => void) => { boundary.invalidated = listener; return () => {}; },
  onProjectPlacesChanged: async () => () => {},
}));
const { HotlistOverlay } = await import("./HotlistOverlay");

const context: FolderOpenContext = {
  source: { pane: "left", tab: 3, route_generation: 1 },
  other: { pane: "right", tab: 4, route_generation: 1 },
};
const all = Array.from({ length: 20 }, (_, i) => {
  const name = "place-" + String(i + 1).padStart(2, "0");
  return { id: name, favorite_id: name, name, path: "/work/" + name, target: { kind: "local", segments: [{ kind: "text", value: name }] },
    availability: { kind: "ready" }, existing_tabs: [], recent: false } as unknown as FolderSearchRow;
});
let revealed: string[];
let onCancel: ReturnType<typeof vi.fn<() => void>>;
let dispose: (() => void) | undefined;
async function settle() { for (let i = 0; i < 40; i++) await Promise.resolve(); }

beforeEach(async () => {
  revealed = []; onCancel = vi.fn<() => void>();
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
  Element.prototype.scrollIntoView = function () { revealed.push(this.querySelector(".favorites-picker__line-name")?.textContent ?? ""); };
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  boundary.query.mockReset(); boundary.send.mockReset();
  boundary.query.mockImplementation(async (request: Query) => {
    const q = request as Record<string, any>;
    if (q.Commands) return { Commands: [] };
    if (q.PlaceAvailability) return { PlaceAvailability: { add_both_panes: { state: "available" }, undo_open: { state: "unavailable", reasons: [] } } };
    if (q.Hotlist) return { Hotlist: { entries: [], groups: [], revision: "store-1", offset: 0, total: 0, mutations_available: true } };
    if (q.FolderSuggestions) return { FolderSuggestions: { records: [], total: 0, more: false, epoch: 1, status: { kind: "enabled" } } };
    if (q.FolderSearch) {
      const { text, source } = q.FolderSearch.query, rows = all.filter(row => row.name.includes(text));
      return { FolderSearch: { rows, pairs: [], pairs_total: 0, groups: [], revision: "search", store_revision: "store-1", text, source, mode: "browse",
        generation: 0, path_input: false, offset: 0, more: false, total: rows.length, quick_keys: [],
        bindings: { open: "Enter", new_tab: "Ctrl+Enter", other: "Alt+Enter", quick_key_modifier: "Alt", copy_here: "F5", move_here: "F6" } } };
    }
    throw new Error("not available in this fixture");
  });
  boundary.send.mockImplementation(async (command: any) => {
    if (command?.Execute?.id === "folders.open" || command?.Execute?.id === "hotlist.go") throw new Error("Folder not found");
    return null;
  });
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(HotlistOverlay, { pane: "left", capture: Promise.resolve(context), onConfirm: vi.fn(), onCancel }), host);
  await settle();
});
afterEach(() => { dispose?.(); document.body.replaceChildren(); vi.unstubAllGlobals(); });

const search = () => document.querySelector<HTMLInputElement>('[data-testid="favorites-search"]')!;
const selected = () => document.querySelector('[role="option"][aria-selected="true"] .favorites-picker__line-name')?.textContent;
const count = () => document.querySelectorAll('[role="option"]').length;
async function press(key: string, target: Element = document.activeElement!, init: KeyboardEventInit = {}) {
  target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init })); await settle();
}
async function type(value: string) { search().value = value; search().dispatchEvent(new InputEvent("input", { bubbles: true })); await settle(); }

it("scrolls every newly highlighted row into view", async () => {
  revealed = [];
  for (let i = 0; i < 12; i++) await press("ArrowDown");
  expect(selected()).toBe("place-13");
  expect(revealed.at(-1)).toBe("place-13");
});

it("a background refresh does not undo the user's own scrolling", async () => {
  await press("ArrowDown"); revealed = [];
  boundary.invalidated(); await settle();
  expect(selected()).toBe("place-02");
  expect(revealed).toEqual([]);
});

it("moves by page and to both ends, leaving Home and End to the caret while text is typed", async () => {
  await press("PageDown"); expect(selected()).toBe("place-09"); // jsdom has no layout: the default step of 8
  await press("PageUp"); expect(selected()).toBe("place-01");
  await press("End"); expect(selected()).toBe("place-20");
  await press("Home"); expect(selected()).toBe("place-01");
  await type("place-1"); await press("End"); expect(selected()).toBe("place-10");
  await press("End", search(), { ctrlKey: true }); expect(selected()).toBe("place-19");
});

it("Esc clears the typed text first and closes the picker second", async () => {
  await type("place-1"); expect(count()).toBe(10);
  await press("Escape");
  expect(search().value).toBe(""); expect(count()).toBe(20); expect(onCancel).not.toHaveBeenCalled();
  await press("Escape");
  expect(onCancel).toHaveBeenCalledOnce();
});

it("the native dialog cancel follows the same two steps", async () => {
  await type("place-1");
  const dialog = document.querySelector("dialog")!;
  dialog.dispatchEvent(new Event("cancel", { cancelable: true })); await settle();
  expect(search().value).toBe(""); expect(onCancel).not.toHaveBeenCalled();
  dialog.dispatchEvent(new Event("cancel", { cancelable: true })); await settle();
  expect(onCancel).toHaveBeenCalledOnce();
});

it("list keys and typing work from a focused button", async () => {
  const chip = document.querySelector<HTMLButtonElement>(".favorites-picker__sources button")!;
  chip.focus(); await press("ArrowDown", chip);
  expect(selected()).toBe("place-02"); expect(document.activeElement).toBe(search());
  chip.focus(); await press("v", chip);
  expect(document.activeElement).toBe(search());
  chip.focus(); await press(" ", chip);
  expect(document.activeElement).toBe(chip);
});

it("arrows move inside the row's action menu without changing the row", async () => {
  await press("ArrowDown"); await press("F10", search(), { shiftKey: true });
  const items = [...document.querySelectorAll<HTMLButtonElement>(".favorites-picker__menu button:not([disabled])")];
  expect(document.activeElement).toBe(items[0]);
  await press("ArrowDown"); expect(document.activeElement).toBe(items[1]);
  await press("End"); expect(document.activeElement).toBe(items.at(-1));
  expect(selected()).toBe("place-02");
});

it("keeps a failed open visible, outside the scrolling rows, when the store reports the recorded failure", async () => {
  await press("Enter");
  const error = () => document.querySelector('[data-testid="favorites-error"]');
  expect(error()?.textContent).toContain("Folder not found");
  boundary.invalidated(); await settle();
  expect(error()?.textContent).toContain("Folder not found");
  expect(error()!.closest(".favorites-picker__results")).toBeNull();
  await press("ArrowDown"); expect(error()).toBeNull();
});
