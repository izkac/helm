import { vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { DynamicResolveArgs, DynamicTargetResolution, FavoriteTarget, FolderOpenContext, FolderSearchRow, FolderSearchWindow } from "../generated/api";
import { HotlistOverlay } from "./HotlistOverlay";

export const context: FolderOpenContext = { source: { pane: "right", tab: 17, route_generation: 3 }, other: { pane: "left", tab: 2, route_generation: 8 } };
export const native: FavoriteTarget = { kind: "local", segments: [{ kind: "text", value: "C" }, { kind: "native", encoding: "windows_wide", hex: "00d8" }] };
export function row(id: string, template?: string, fs = false): FolderSearchRow {
  return { id, favorite_id: id, name: id, path: template ?? "C:/literal/{GUID}/%/$/@", target: template ? { kind: "template", template } : native,
    ...(template ? { dynamic: { template, class: fs ? "file_system" as const : "no_io" as const } } : {}), existing_tabs: [], recent: false, availability: { kind: "ready" } };
}
export const rows = [row("date", "{home}/{{archive}}/{yyyy}"), row("newest", "{home}/{newest:release-*}", true), row("literal")];
export function page(args: Record<string, any>, items = rows): FolderSearchWindow {
  return { ...args, outline: undefined, text: args.text ?? "", source: args.source ?? "all", mode: "browse", offset: args.offset ?? 0, generation: args.generation ?? 0,
    rows: items, pairs: [], groups: [], total: 100, more: (args.offset ?? 0) === 0, revision: "search", store_revision: "store", path_input: false, quick_keys: [],
    bindings: { open: "Enter", new_tab: "Ctrl+Enter", other: "Alt+Enter", quick_key_modifier: "Alt", show_target: "Ctrl+K, T", copy_here: "F5", move_here: "F6" } };
}
export function resolution(args: DynamicResolveArgs, patch: Partial<DynamicTargetResolution> = {}): DynamicTargetResolution {
  return { intent: args.intent, generation: args.generation, source: args.source, store_revision: "store", canonical_template: "{home}/{yyyy}", class: "no_io",
    status: "complete", progress: "normal", outcome: { kind: "resolved", destination: { target: native, path: "C:/display-only/2026", source: "favorites" } }, ...patch };
}
export async function settle() { for (let n = 0; n < 70; n++) await Promise.resolve(); }
export function press(target: Element, key: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init }); target.dispatchEvent(event); return event;
}
export function button(label: string) { return [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent?.trim() === label)!; }
export function setup(boundary: { query: ReturnType<typeof vi.fn>; send: ReturnType<typeof vi.fn> }) {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.stubGlobal("navigator", { clipboard: { writeText: vi.fn(async () => {}) } });
  boundary.query.mockReset(); boundary.send.mockReset();
  boundary.query.mockImplementation(async (q: any) => {
    if (q === "FolderPickerBindings") return { FolderPickerBindings: page({}).bindings };
    if (q.Commands) return { Commands: [] };
    if (q.PlaceAvailability) return { PlaceAvailability: { add_both_panes: { state: "available" } } };
    if (q.Hotlist) return { Hotlist: { entries: [], groups: [], revision: "store", offset: 0, total: 0, mutations_available: true } };
    if (q.FolderFavoriteDraft) throw new Error("No draft");
    if (q.FolderSearch) return { FolderSearch: page(q.FolderSearch.query) };
    if (q.ResolveFavoriteTarget) return { FavoriteTargetResolution: resolution(q.ResolveFavoriteTarget.query) };
    throw new Error(`Unexpected query ${JSON.stringify(q)}`);
  });
  boundary.send.mockImplementation(async (c: any) => {
    if (c.Execute?.id === "folders.open") return { FolderOpen: { intent: c.Execute.args.intent, status: "opened" } };
    if (c.Execute?.id === "folders.cancel" || c.Execute?.id === "hotlist.manage_open") return "Ok";
    throw new Error(`Unexpected command ${JSON.stringify(c)}`);
  });
}
export async function picker() {
  const host = document.body.appendChild(document.createElement("div")), confirmed = vi.fn(), cancelled = vi.fn();
  const dispose = render(() => createComponent(HotlistOverlay, { capture: Promise.resolve(context), onConfirm: confirmed, onCancel: cancelled }), host);
  await settle();
  return { dispose, confirmed, cancelled, input: document.querySelector<HTMLInputElement>('[data-testid="favorites-search"]')! };
}
