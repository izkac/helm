/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { BindingPreview, Command, CommandInfo, HotlistEntry, Query } from "../generated/api";
const boundary = vi.hoisted(() => ({ query: vi.fn(), dispatch: vi.fn(), execute: vi.fn(), listeners: new Set<() => void>() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.dispatch }));
vi.mock("../coreCommandGateway", async importOriginal => ({ ...await importOriginal<typeof import("../coreCommandGateway")>(), execute: boundary.execute }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async (run: () => void) => { boundary.listeners.add(run); return () => boundary.listeners.delete(run); } }));
const { HelpOverlay } = await import("./HelpOverlay");
const { FavoritesManagerOverlay } = await import("./FavoritesManagerOverlay");
const { KeymapSection } = await import("./KeymapSection");
let dispose: (() => void) | undefined;
let records: HotlistEntry[], commands: CommandInfo[], preview: BindingPreview;
const settle = async () => { for (let i = 0; i < 50; i++) await Promise.resolve(); };
function host() { const el = document.createElement("div"); document.body.append(el); return el; }
function text(input: HTMLInputElement, value: string) { input.value = value; input.dispatchEvent(new Event("input", { bubbles: true })); }
function button(label: string) { return [...document.querySelectorAll<HTMLButtonElement>("button")].find(el => el.textContent?.trim() === label)!; }
beforeEach(() => {
  boundary.query.mockReset(); boundary.dispatch.mockReset(); boundary.execute.mockReset();
  boundary.listeners.clear();
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  records = [{ id: "a", name: "Archive", path: "/archive", target: { kind: "local", segments: [] }, bindings: ["Ctrl+1"] }];
  commands = [{ id: "hotlist.go", title: "Go to Favorite", category: "Hotlist", args_schema: { anyOf: [{ type: "null" }, { type: "object" }] },
    bindings: ["Ctrl+D", ...Array.from({ length: 10 }, (_, i) => `Alt+Shift+${String.fromCharCode(65 + i)}`)],
    binding_details: [{ chord: "Ctrl+D", args: null }, ...Array.from({ length: 10 }, (_, i) => ({ chord: `Alt+Shift+${String.fromCharCode(65 + i)}`, args: { id: `id-${i}` }, target: { kind: "favorite" as const, id: `id-${i}`, name: i === 0 ? "Archive" : `Saved ${i}` } }))] }];
  preview = { chord: "Ctrl+Shift+H", command: "hotlist.go", args: { id: "a" }, target: { kind: "favorite", id: "a", name: "Archive" }, host_warnings: [], compositions: [
    { composition: "desktop", displaced_bindings: [{ command: "hotlist.go", binding: { chord: "Ctrl+Shift+H", args: { id: "other" }, target: { kind: "favorite", id: "other", name: "Other folder" } } }] },
    { composition: "terminal", displaced_bindings: [] },
  ] };
  boundary.query.mockImplementation(async (q: Query) => {
    if (q === "Connections") return { Connections: [] };
    if (q === "Settings") return { Settings: { keymap: { preset: "quickthorn-default" } } };
    if (q === "FolderPickerBindings") return { FolderPickerBindings: { open: "Enter", other: "Alt+Enter", new_tab: "Ctrl+Enter", quick_key_modifier: "Alt" } };
    if (typeof q !== "string" && "Commands" in q) return { Commands: q.Commands.query && q.Commands.query === "Archive" ? [] : commands };
    if (typeof q !== "string" && "BindingPreview" in q) return { BindingPreview: preview };
    if (typeof q !== "string" && ("Hotlist" in q || "Favorite" in q)) return { Hotlist: { entries: records, groups: [], revision: "store", total: records.length, offset: 0, mutations_available: true } };
    throw new Error(`Unexpected query ${JSON.stringify(q)}`);
  });
  boundary.dispatch.mockImplementation(async (q: Command) => {
    if (typeof q !== "string" && "RebindKey" in q) return { KeymapRebound: { displaced: ["hotlist.go"] } };
    return null;
  });
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.unstubAllGlobals(); });
it("5.6 Help searches favorite labels, keeps one command, and discloses overflow after eight captures", async () => {
  dispose = render(() => createComponent(HelpOverlay, { onDismissed: () => {}, onCustomize: () => {} }), host()); await settle();
  const row = document.querySelector('[data-testid="help-command-hotlist-go"]')!;
  expect(row.textContent).toContain("Archive");
  expect(row.textContent).toContain("Alt+Shift+A → Archive");
  expect(row.querySelectorAll('[data-testid="help-binding-cap"]')).toHaveLength(9);
  expect(row.textContent).not.toContain("Saved 9");
  document.querySelector<HTMLButtonElement>('[data-testid="help-details-hotlist-go"]')!.click(); await settle();
  expect(row.textContent).toContain("Saved 9");
  text(document.querySelector<HTMLInputElement>('[data-testid="help-search"]')!, "Archive"); await settle();
  expect(document.querySelectorAll('[data-testid="help-command-hotlist-go"]')).toHaveLength(1);
  expect(boundary.dispatch).not.toHaveBeenCalled(); expect(boundary.execute).not.toHaveBeenCalled();
});
it("5.6 Help refreshes missing target truth after an external favorites invalidation and cleans up", async () => {
  dispose = render(() => createComponent(HelpOverlay, { onDismissed: () => {}, onCustomize: () => {} }), host()); await settle();
  commands = [{ ...commands[0]!, binding_details: [{ chord: "Ctrl+D", args: null }, { chord: "Alt+Shift+A", args: { id: "gone" }, target: { kind: "missing", id: "gone" } }] }];
  boundary.listeners.forEach(run => run()); await settle();
  expect(document.body.textContent).toContain("Missing favorite (gone)");
  dispose?.(); dispose = undefined; await settle(); expect(boundary.listeners.size).toBe(0);
});
it("5.6 manager confirms real preview before persisting exact ID independently of a dirty favorite", async () => {
  dispose = render(() => createComponent(FavoritesManagerOverlay, { initialId: "a", onClose: () => {} }), host()); await settle();
  text(document.querySelector<HTMLInputElement>('[data-testid="favorite-name"]')!, "Unsaved label");
  expect(document.querySelector('[data-testid="favorite-shortcut-field"]')).not.toBeNull();
  button("Add shortcut").click(); await settle();
  const capture = document.querySelector<HTMLElement>('[data-testid="favorite-shortcut-capture"]')!;
  capture.dispatchEvent(new KeyboardEvent("keydown", { key: "H", ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true })); await settle();
  expect(boundary.query.mock.calls.some(([q]) => q.BindingPreview?.args?.id === "a")).toBe(true);
  expect(document.body.textContent).toContain("Other folder");
  expect(boundary.dispatch).not.toHaveBeenCalled(); expect(boundary.execute).not.toHaveBeenCalled();
  button("Confirm shortcut").click(); await settle();
  expect(boundary.dispatch).toHaveBeenCalledWith({ RebindKey: { chord: "Ctrl+Shift+H", command: "hotlist.go", args: { id: "a" } } });
  expect(document.querySelector<HTMLInputElement>('[data-testid="favorite-name"]')!.value).toBe("Unsaved label");
  expect(boundary.execute).not.toHaveBeenCalled();
});
it("5.6 Settings searches bound favorite labels and places exact shortcut actions outside listbox options", async () => {
  const registryChanged = vi.fn();
  dispose = render(() => createComponent(KeymapSection, { onRegistryChange: registryChanged }), host()); await settle();
  text(document.querySelector<HTMLInputElement>('[data-testid="keymap-filter"]')!, "Archive"); await settle();
  const option = document.querySelector('[role="option"][data-command-id="hotlist.go"]') ?? document.querySelector('[data-testid="keymap-command-hotlist.go"]');
  expect(document.body.textContent).toContain("Archive");
  expect(option?.querySelector("button")).toBeNull();
  expect(option?.getAttribute("aria-label")).toContain("Alt+Shift+A → Archive");
  expect(button("Remove shortcut")).toBeDefined(); expect(button("Change")).toBeDefined();
});
it("5.6 ordinary Go to Favorite capture keeps null arguments for its null-or-object command schema", async () => {
  dispose = render(() => createComponent(KeymapSection, { onRegistryChange: () => {} }), host()); await settle();
  document.querySelector<HTMLButtonElement>('[data-testid="keymap-rebind"]')!.click(); await settle();
  document.querySelector<HTMLElement>('[data-testid="keymap-command-list"]')!.dispatchEvent(new KeyboardEvent("keydown", { key: "J", ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true })); await settle();
  expect(boundary.dispatch).toHaveBeenCalledWith({ RebindKey: { chord: "Ctrl+Shift+J", command: "hotlist.go" } });
});
it("5.6 favorite removal names the affected chords and Undo recovery without rewriting the keymap", async () => {
  dispose = render(() => createComponent(FavoritesManagerOverlay, { initialId: "a", onClose: () => {} }), host()); await settle();
  boundary.execute.mockImplementationOnce(async () => { records = []; return { FavoriteMutation: { changed: true, revision: "removed", undo_token: "undo" } }; });
  button("Remove favorite").click(); await settle();
  expect(document.body.textContent).toContain("Ctrl+1");
  expect(document.body.textContent).toContain("Undo reconnects");
  expect(boundary.dispatch).not.toHaveBeenCalled();
});
it("5.6 Settings refreshes a removed favorite's target state while open", async () => {
  dispose = render(() => createComponent(KeymapSection, { onRegistryChange: () => {} }), host()); await settle();
  commands = [{ ...commands[0]!, bindings: ["Alt+Shift+A"], binding_details: [{ chord: "Alt+Shift+A", args: { id: "gone" }, target: { kind: "missing", id: "gone" } }] }];
  boundary.listeners.forEach(run => run()); await settle();
  expect(document.body.textContent).toContain("Missing favorite (gone)");
  dispose?.(); dispose = undefined; await settle(); expect(boundary.listeners.size).toBe(0);
});
it("5.6 an unsaved favorite disables its keyboard shortcut field", async () => {
  records = []; dispose = render(() => createComponent(FavoritesManagerOverlay, { onClose: () => {} }), host()); await settle();
  const field = document.querySelector<HTMLFieldSetElement>('[data-testid="favorite-shortcut-field"]')!;
  expect(field.disabled).toBe(true); expect(button("Add shortcut").disabled).toBe(true);
});
it("5.6 shortcut capture returns focus on Escape and puts confirmation at the keyboard after preview", async () => {
  dispose = render(() => createComponent(FavoritesManagerOverlay, { initialId: "a", onClose: () => {} }), host()); await settle();
  const add = button("Add shortcut"); add.focus(); add.click(); await settle();
  let capture = document.querySelector<HTMLElement>('[data-testid="favorite-shortcut-capture"]')!;
  expect(document.activeElement).toBe(capture);
  capture.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })); await settle();
  expect(document.activeElement).toBe(add);
  add.click(); await settle(); capture = document.querySelector<HTMLElement>('[data-testid="favorite-shortcut-capture"]')!;
  capture.dispatchEvent(new KeyboardEvent("keydown", { key: "H", ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true })); await settle();
  expect(document.activeElement).toBe(button("Confirm shortcut"));
  button("Cancel shortcut").click(); await settle(); expect(document.activeElement).toBe(add);
});
it("5.6 a delayed shortcut preview preserves focus deliberately moved to another Settings field", async () => {
  dispose = render(() => createComponent(KeymapSection, { onRegistryChange: () => {} }), host()); await settle();
  const change = button("Change"); change.focus(); change.click(); await settle();
  let finish!: (value: unknown) => void;
  boundary.query.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  document.querySelector<HTMLElement>('[data-testid="favorite-shortcut-capture"]')!.dispatchEvent(new KeyboardEvent("keydown", { key: "H", ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true })); await settle();
  const other = document.querySelector<HTMLInputElement>('[data-testid="keymap-filter"]')!; other.focus();
  finish({ BindingPreview: preview }); await settle();
  expect(document.activeElement).toBe(other);
  expect(button("Confirm shortcut")).toBeDefined();
});
