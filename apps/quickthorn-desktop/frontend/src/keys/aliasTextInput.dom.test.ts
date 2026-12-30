/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { FolderOpenContext } from "../generated/api";
import { mountFind, unmountAll, settle, byTestId, typeInto, clickTestId } from "../overlays/findOverlayHarness";

const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {}, onProjectPlacesChanged: async () => () => {} }));
const { HotlistOverlay } = await import("../overlays/HotlistOverlay");
const { TransferRequestDialog } = await import("./TransferRequestDialog");
const { CoreCommandGateway } = await import("../coreCommandGateway");
const { ChordResolver } = await import("./resolver");
const { routeKeyDown } = await import("./keyboardRoute");
const context: FolderOpenContext = { source: { pane: "left", tab: 1, route_generation: 1 }, other: { pane: "right", tab: 2, route_generation: 1 } };
const bindings = { open: "Ctrl+Alt+@", new_tab: "Ctrl+Enter", other: "Alt+Enter", quick_key_modifier: "Alt", copy_here: "Ctrl+Alt+@" };
let disposers: (() => void)[] = [];
beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  boundary.query.mockReset(); boundary.send.mockReset();
  boundary.query.mockImplementation(async (q: any) => {
    if (q === "FolderPickerBindings") return { FolderPickerBindings: bindings };
    if (q.Commands) return { Commands: [] };
    if (q.PlaceAvailability) return { PlaceAvailability: { add_both_panes: { state: "available" } } };
    if (q.Hotlist) return { Hotlist: { entries: [], groups: [], revision: "saved", total: 0, offset: 0, mutations_available: true } };
    if (q.FolderFavoriteDraft) throw new Error("No current draft in keyboard fixture");
    if (q.ResolveChord) return { ChordResolution: { Command: { id: "test.conflicting_binding", args: {} } } };
    if (q.FolderSearch) return { FolderSearch: { ...q.FolderSearch.query, outline: undefined, entry: { kind: "search" }, bindings, rows: [{ id: "selected", name: "Selected folder", path: "/selected", target: { kind: "local", segments: [] }, availability: { kind: "ready" }, recent: false, existing_tabs: [] }],
      revision: "search", store_revision: "saved", offset: 0, total: 1, more: false, quick_keys: [] } };
    throw new Error(`Unexpected keyboard query ${JSON.stringify(q)}`);
  });
  boundary.send.mockResolvedValue(null);
});
afterEach(() => { disposers.forEach(d => d()); disposers = []; unmountAll(); vi.unstubAllGlobals(); });
function host() { const h = document.createElement("div"); document.body.append(h); return h; }
function key(target: HTMLElement, key: string, init: KeyboardEventInit = {}) { const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init }); target.dispatchEvent(event); return event; }
async function picker() {
  disposers.push(render(() => createComponent(HotlistOverlay, { capture: Promise.resolve(context), onConfirm: vi.fn(), onCancel: vi.fn() }), host()));
  await settle(); return byTestId<HTMLInputElement>("favorites-search");
}
async function transfer() {
  const send = vi.fn(async () => null);
  const gateway = new CoreCommandGateway(send, async (q: any) => {
    if (q.PrepareTransfer) return { TransferDraft: { capture: 1, operation: "Copy", count: 1, total_bytes: 12, destination: "/out", origin: { kind: "pane", pane: "left" } } };
    if (q.ValidateTransfer) return { TransferValidation: { ...q.ValidateTransfer, interpretation: "Directory", refusal: null, resolved_destination: q.ValidateTransfer.destination } };
    return { TransferReleased: { capture: 1 } };
  });
  await gateway.execute("file.copy");
  disposers.push(render(() => createComponent(TransferRequestDialog, { requests: gateway.transfers }), host()));
  await settle(); return { input: document.querySelector<HTMLInputElement>("input")!, gateway, send };
}

it.each([
  { ctrlKey: true, altKey: true, modifierAltGraph: false },
  { ctrlKey: true, altKey: true, modifierAltGraph: true },
  { ctrlKey: false, altKey: true, modifierAltGraph: true },
])("picker preserves printable @ before a conflicting picker binding (%j)", async modifiers => {
  const input = await picker(); input.focus();
  const event = key(input, "@", { code: "KeyV", ...modifiers });
  expect(event.defaultPrevented).toBe(false);
  await settle(); expect(boundary.send).not.toHaveBeenCalled();
  // jsdom does not insert text from keydown. Drive the input continuation only
  // when it was left available; this is DOM routing evidence, not native AltGr proof.
  input.value = "@"; input.dispatchEvent(new InputEvent("input", { bubbles: true, data: "@", inputType: "insertText" })); await settle();
  expect(boundary.query.mock.calls.some(([q]) => q.FolderSearch?.query.text === "@")).toBe(true);
});

it("picker leaves Dead and IME key defaults intact before chord handling", async () => {
  const input = await picker();
  for (const event of [key(input, "Dead", { ctrlKey: true, altKey: true }), key(input, "Enter", { isComposing: true }), key(input, "F5", { isComposing: true })]) expect(event.defaultPrevented).toBe(false);
  await settle(); expect(boundary.send).not.toHaveBeenCalled();
});

it("transfer destination keeps AltGr, dead keys and IME Enter as text without confirming", async () => {
  const { input, gateway, send } = await transfer();
  for (const event of [key(input, "@", { code: "KeyQ", ctrlKey: true, altKey: true, modifierAltGraph: true }), key(input, "Dead"), key(input, "Enter", { isComposing: true })]) expect(event.defaultPrevented).toBe(false);
  input.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
  expect(key(input, "Enter").defaultPrevented).toBe(false);
  await settle(); expect(send).not.toHaveBeenCalled();
  input.value = "@Proj/ä"; input.dispatchEvent(new InputEvent("input", { bubbles: true, data: "ä", isComposing: true }));
  expect(gateway.transfers.state()?.destination).toBe("@Proj/ä");
  input.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true, data: "ä" }));
});

it("Find root does not add a folder or start a search during IME composition", async () => {
  const { backend } = mountFind({ hits: [], activePanePath: "/search" }); await settle();
  await typeInto("find-root-input", "/first"); await clickTestId("find-root-add"); await typeInto("find-root-input", "/second");
  const input = byTestId<HTMLInputElement>("find-root-input");
  expect(key(input, "Enter", { isComposing: true }).defaultPrevented).toBe(false);
  input.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
  expect(key(input, "Enter").defaultPrevented).toBe(false);
  await settle();
  expect(document.querySelectorAll('[data-testid="find-loaded-roots"] > li')).toHaveLength(1);
  expect(input.value).toBe("/second"); expect(backend.starts()).toEqual([]);
  input.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true }));
  key(input, "Enter"); await settle(); expect(document.querySelectorAll('[data-testid="find-loaded-roots"] > li')).toHaveLength(2);
});

it("shared shell route keeps text events ahead of even an allowed editable shortcut, while a normal shortcut still runs", async () => {
  const input = document.createElement("input"); document.body.append(input); input.focus();
  const resolver = new ChordResolver(), executed = vi.fn();
  const routes: Promise<void>[] = [];
  const deps = { overlays: () => ({}), activeTab: () => 1, gate: { pending: () => null, mark: () => ({ tab: 1, executions: 0, invalidations: 0 }), noteExecution: vi.fn(), request: () => true }, feed: (e: KeyboardEvent) => resolver.feed(e),
    allowEditableTarget: () => true, setPending: vi.fn(), onExecuted: executed, onNeedsName: vi.fn(), onNeedsRename: vi.fn(), onNeedsHotlist: vi.fn(), onFailed: vi.fn(), onUnbound: vi.fn() };
  const listener = (event: KeyboardEvent) => { routes.push(routeKeyDown(event, deps as never)); };
  input.addEventListener("keydown", listener);
  const events = [key(input, "@", { code: "KeyV", ctrlKey: true, altKey: true }), key(input, "@", { code: "KeyQ", ctrlKey: true, altKey: true, modifierAltGraph: true }), key(input, "@", { code: "KeyQ", altKey: true, modifierAltGraph: true }), key(input, "Dead"), key(input, "f", { ctrlKey: true, isComposing: true }), key(input, "Process", { keyCode: 229 })];
  await Promise.all(routes); routes.length = 0;
  expect(events.map(event => event.defaultPrevented)).toEqual(events.map(() => false));
  expect(boundary.query).not.toHaveBeenCalled(); expect(boundary.send).not.toHaveBeenCalled(); expect(executed).not.toHaveBeenCalled();
  key(input, "f", { ctrlKey: true }); await Promise.all(routes);
  expect(executed).toHaveBeenCalledTimes(1); expect(boundary.send).toHaveBeenCalledTimes(1);
  input.removeEventListener("keydown", listener);
});
