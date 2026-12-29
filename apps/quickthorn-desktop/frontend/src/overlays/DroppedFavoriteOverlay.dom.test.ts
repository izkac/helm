/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import type { DroppedFavoriteDraft, Query, QueryResult } from "../generated/api";
import { DroppedFavoriteOffer, type DroppedFavoriteState } from "./droppedFavorite";
import type { AddNetworkLocationOverlayProps } from "./AddNetworkLocationOverlay";
const children = vi.hoisted(() => ({network: null as AddNetworkLocationOverlayProps | null, manager: null as {initialId?: string; onClose: () => void} | null}));
vi.mock("./AddNetworkLocationOverlay", () => ({AddNetworkLocationOverlay: (props: AddNetworkLocationOverlayProps) => {
  children.network = props; return document.createElement("section");
}}));
vi.mock("./FavoritesManagerOverlay", () => ({FavoritesManagerOverlay: (props: {initialId?: string; onClose: () => void}) => {
  children.manager = props; const element = document.createElement("section"); element.dataset.testid = "shared-manager"; return element;
}}));
import { DroppedFavoriteOverlay } from "./DroppedFavoriteOverlay";
const draft: DroppedFavoriteDraft = {token: 61, name: "Quarterly reports", target: {kind: "local", segments: [{kind: "text", value: "reports"}]}};
let dispose: (() => void) | undefined;
beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
  children.network = null; children.manager = null;
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.useRealTimers(); });
async function settle() { for (let i = 0; i < 50; i++) await Promise.resolve(); }
function deferred<T>() { let resolve!: (value: T) => void, reject!: (error: unknown) => void;
  const promise = new Promise<T>((yes, no) => {resolve = yes; reject = no;}); return {promise, resolve, reject}; }
function fixture() {
  const ready = deferred<QueryResult>(), persisted = deferred<QueryResult | null>();
  const query = vi.fn(async (q: Query): Promise<QueryResult> => {
    if (typeof q !== "string" && "PrepareDroppedFavorite" in q) return ready.promise;
    if (typeof q !== "string" && "Hotlist" in q) return {Hotlist: {entries: [], groups: [], offset: 0, total: 0, revision: "seen", mutations_available: true}};
    return {TransferReleased: {capture: 0}};
  });
  const execute = vi.fn(() => persisted.promise), release = vi.fn(async () => {});
  const [state, setState] = createSignal<DroppedFavoriteState | null>(null);
  const controller = new DroppedFavoriteOffer({query, execute, changed: setState});
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(DroppedFavoriteOverlay, {controller, get state() { return state()!; }}), host);
  void controller.open({source: {kind: "retained", capture: 17}, pane: "left", operation: "Copy", release});
  return {controller, ready, persisted, query, execute, release, host};
}
function button(label: string): HTMLButtonElement {
  const found = [...document.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === label);
  expect(found, label).toBeDefined(); return found!;
}
it("names the folder, focuses Save in the top layer, and Enter waits for the actual persistence receipt before Saved/Edit/Undo", async () => {
  const f = fixture(); f.ready.resolve({DroppedFavoriteDraft: draft}); await settle();
  expect(f.host.querySelector("dialog")?.open).toBe(true); expect(f.host.textContent).toContain(draft.name);
  expect(document.activeElement).toBe(button("Save"));
  button("Save").dispatchEvent(new KeyboardEvent("keydown", {key: "Enter", bubbles: true, cancelable: true})); await settle();
  expect(f.execute).toHaveBeenCalledWith("hotlist.add", {dropped_folder: draft.token, expected_revision: "seen"});
  expect(f.host.textContent).not.toContain("Saved"); expect(f.host.textContent).not.toContain("Undo");
  f.persisted.resolve({FavoriteMutation: {changed: true, record_id: "saved-1", revision: "written", undo_token: "undo"}}); await settle();
  expect(f.host.textContent).toContain("Saved"); expect(button("Undo")).toBeDefined(); button("Edit").click();
  await settle(); expect(children.manager?.initialId).toBe("saved-1");
});
it("renders pending at500ms and Cancel sends cancellation before blocked Prepare resolves", async () => {
  vi.useFakeTimers(); const f = fixture(); vi.advanceTimersByTime(499); await settle();
  expect(f.host.textContent).not.toContain("Checking folder"); vi.advanceTimersByTime(1); await settle();
  expect(f.host.textContent).toContain("Checking folder"); button("Cancel").click();
  expect(f.query).toHaveBeenCalledWith({CancelDroppedFavorite: {intent: expect.any(String)}}); expect(f.execute).not.toHaveBeenCalled();
  f.ready.resolve({DroppedFavoriteDraft: draft}); await settle();
  expect(f.controller.state).toBeNull(); expect(f.query).toHaveBeenCalledWith({ReleaseDroppedFavorite: {token: draft.token}});
});
it("shows no Save offer before classification and Escape cancels even before the pending indicator", async () => {
  const f = fixture(); await settle();
  expect(f.host.querySelector("dialog")).toBeNull(); expect(f.host.textContent).toBe("");
  const escape = new KeyboardEvent("keydown", {key: "Escape", bubbles: true, cancelable: true});
  window.dispatchEvent(escape);
  expect(escape.defaultPrevented).toBe(true); expect(f.controller.state).toBeNull();
  expect(f.query).toHaveBeenCalledWith({CancelDroppedFavorite: {intent: expect.any(String)}});
  f.ready.resolve({DroppedFavoriteDraft: draft}); await settle();
  expect(f.host.querySelector("dialog")).toBeNull(); expect(f.execute).not.toHaveBeenCalled();
});
it.each(["file", "multiple", "unsupported"])("%s displays guidance with no Save offer", async refusal => {
  const f = fixture(); f.ready.reject(new Error(refusal)); await settle();
  expect(f.host.querySelector('[data-testid="dropped-favorite-offer"]')).toBeNull();
  expect(f.host.querySelector('[data-testid="favorite-drop-guidance"]')?.textContent).toMatch(/Drop on a favorite to copy.*single folder.*save/);
  expect([...f.host.querySelectorAll("button")].map(button => button.textContent)).toEqual(["Close"]);
  expect(f.execute).not.toHaveBeenCalled();
});
it("an old dialog's asynchronously delivered close event cannot dismiss a newer folder owner", async () => {
  vi.useFakeTimers();
  HTMLDialogElement.prototype.close = function () {
    this.open = false; setTimeout(() => this.dispatchEvent(new Event("close")), 0);
  };
  const f = fixture(); f.ready.resolve({DroppedFavoriteDraft: draft}); await settle();
  button("Cancel").click();
  await f.controller.open({source: {kind: "external", paths: ["/next"]}, pane: null, operation: "Copy", release: vi.fn(async () => {})});
  await settle(); const next = f.controller.state;
  vi.advanceTimersByTime(0); await settle();
  expect(f.controller.state).toBe(next); expect(f.controller.state?.phase).toBe("ready");
});
it("reveals an existing record in the ordinary manager and shows no Saved feedback", async () => {
  const f = fixture(); f.ready.resolve({DroppedFavoriteDraft: {...draft, saved_id: "existing-4"}}); await settle();
  expect(children.manager?.initialId).toBe("existing-4"); expect(f.host.textContent).not.toContain("Saved"); expect(f.execute).not.toHaveBeenCalled();
});
it("hands the captured remote root to shared Save connection and its stable returned id to ordinary Add", async () => {
  const f = fixture(); f.ready.resolve({DroppedFavoriteDraft: {token: 62, name: "Remote reports", connection: {kind: "sftp", host: "server", username: "pat", port: 2200, remote_root: "/root-b", relative_path: "reports"}}}); await settle();
  button("Save").click(); await settle();
  expect(children.network?.initialDraft).toMatchObject({type: "sftp", intent: "save", host: "server", port: 2200, username: "pat", remote_root: "/root-b"});
  void children.network!.onSaved!("root-b-id"); await settle();
  expect(f.execute).toHaveBeenCalledWith("hotlist.add", {dropped_folder: 62, expected_revision: "seen", saved_connection_id: "root-b-id"});
  expect(f.host.textContent).not.toContain("Saved"); f.persisted.resolve({FavoriteMutation: {changed: true, revision: "written", record_id: "saved-remote"}}); await settle();
});
