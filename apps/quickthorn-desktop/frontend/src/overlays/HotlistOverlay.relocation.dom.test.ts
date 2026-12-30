/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { FavoriteRelocationObservation, FolderOpenResult, HotlistRelocateResult } from "../generated/api";
const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn(), invalidate: undefined as (() => void) | undefined }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async (callback: () => void) => { boundary.invalidate = callback; return () => {}; }, onProjectPlacesChanged: async () => () => {} }));
const { setup, picker, settle, button, page, row, context, press } = await import("./dynamicPickerFixture");
const { HotlistOverlay } = await import("./HotlistOverlay");
const { FavoritesQuickMenu } = await import("./FavoritesQuickMenu");
const favorite = row("moved");
const offer: FavoriteRelocationObservation = { status: "offered", favorite_id: favorite.id, candidate: "C:/a-very-long-parent/" + "renamed-folder/".repeat(12), token: "opaque-do-not-parse", expires_at: "2099-01-01T00:00:00Z" };
const missing = (relocation: FavoriteRelocationObservation = offer): FolderOpenResult => ({ intent: "original-missing", status: "failed", error: { kind: "Vfs", reason: "Original path missing", action: null, target: null }, relocation });
const mutation = { changed: true, record_id: favorite.id, revision: "committed-revision", undo_token: "real-undo" };
let dispose: (() => void) | undefined;
let lookup: FolderOpenResult, confirmation: HotlistRelocateResult;
beforeEach(() => {
  setup(boundary); lookup = missing(); confirmation = { status: "updated", mutation, open: { intent: "nested-intent", status: "opened" } };
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => q.FolderSearch ? { FolderSearch: page(q.FolderSearch.query, [favorite]) }
    : q.Favorite ? { Hotlist: { entries: [favorite], groups: [], revision: "store", offset: 0, total: 1, mutations_available: true } }
    : q.FolderOpen ? { FolderOpen: { intent: q.FolderOpen.intent, status: "failed", error: { kind: "Vfs", reason: "Nested listing denied", action: null, target: null } } } : original(q));
  boundary.send.mockImplementation(async (c: any) => c.Execute.id === "folders.open" ? { FolderOpen: lookup }
    : c.Execute.id === "hotlist.relocate" ? { FavoriteRelocation: confirmation }
    : c.Execute.id === "hotlist.undo" || c.Execute.id === "hotlist.remove" ? { FavoriteMutation: mutation } : "Ok");
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.unstubAllGlobals(); vi.useRealTimers(); });
async function offered() {
  const view = await picker(); dispose = view.dispose;
  view.input.value = "keep my query"; view.input.dispatchEvent(new Event("input", { bubbles: true })); await settle();
  press(view.input, "Enter"); await settle(); return view;
}
function prompt() { return document.querySelector<HTMLElement>('[data-testid="favorite-relocation-prompt"]'); }
it("6.2 keeps query/row, shows the full candidate, traps nested focus, and Escape returns to the originating row without a mutation", async () => {
  const view = await offered();
  expect(prompt()?.textContent).toContain(offer.candidate);
  expect(view.input.value).toBe("keep my query");
  expect(button("Update and open").className).toContain("primary");
  expect(document.activeElement).toBe(button("Update and open"));
  const cancel = button("Cancel"); cancel.focus();
  vi.spyOn(HTMLElement.prototype, "getClientRects").mockReturnValue([{ width: 1 }] as any);
  press(cancel, "Tab"); expect(document.activeElement).toBe(button("Update and open"));
  press(button("Update and open"), "Escape"); await settle();
  expect(prompt()).toBeNull(); expect(view.cancelled).not.toHaveBeenCalled();
  expect(document.activeElement?.getAttribute("role")).toBe("option");
  expect(document.activeElement?.getAttribute("aria-selected")).toBe("true");
  expect(document.body.textContent).toContain("Original path missing");
  expect(document.body.textContent).not.toContain("update favorite?");
  expect(boundary.send.mock.calls.map(([c]) => c.Execute.id)).toEqual(["folders.open"]);
});
it.each([
  [{ status: "in_trash" }, "Recycle Bin"], [{ status: "not_found", limited_coverage: false }, "not found"],
  [{ status: "not_found", limited_coverage: true }, "limited"], [{ status: "ambiguous" }, "More than one"],
  [{ status: "volume_unavailable" }, "unavailable"], [{ status: "volume_mismatch" }, "different volume"],
  [{ status: "timed_out" }, "timed out"], [{ status: "busy" }, "busy"],
] as const)("6.2 presents lookup %j with repair actions and no update", async (result, message) => {
  lookup = missing({ ...result, favorite_id: favorite.id }); await offered();
  expect(document.body.textContent).toContain(message); expect(button("Update and open")).toBeUndefined();
  expect(button("Edit path")).toBeDefined(); expect(button("Remove favorite")).toBeDefined();
});
it.each(["unknown_token", "expired", "target_changed", "candidate_changed", "superseded", "context_changed"] as const)("6.2 retires stale offer %s and retains repair", async reason => {
  confirmation = { status: "stale_offer", reason }; await offered(); button("Update and open").click(); await settle();
  expect(prompt()?.textContent).toContain(({ unknown_token: "no longer available", expired: "expired", target_changed: "favorite changed", candidate_changed: "moved or changed", superseded: "newer activation", context_changed: "destination changed" })[reason]);
  expect(button("Update and open")).toBeUndefined(); expect(button("Open once")).toBeUndefined();
  expect(button("Edit path")).toBeDefined(); expect(button("Remove favorite")).toBeDefined();
});
it.each([true, false])("6.2 conflict removes update and honors verified Open once availability %s", async available => {
  confirmation = { status: "revision_conflict", error: { kind: "Vfs", reason: "changed elsewhere", action: null, target: null }, open_once_available: available, expires_at: offer.expires_at };
  await offered(); button("Update and open").click(); await settle();
  expect(prompt()?.textContent).toContain("Favorites changed"); expect(button("Update and open")).toBeUndefined();
  expect(prompt()?.textContent).toContain(offer.candidate);
  expect(!!button("Open once")).toBe(available);
  if (available) {
    confirmation = { status: "open_once", open: { intent: "once-intent", status: "opened" } };
    button("Open once").click(); await settle(); expect(document.body.textContent).toContain("Opened once");
    expect(document.querySelector('[data-testid="favorite-saved"]')).toBeNull();
  }
});
it("6.2 verification failure never falls through to navigation and retains repair", async () => {
  confirmation = { status: "verification_failed", error: { kind: "Vfs", reason: "Identity verification denied", action: null, target: null } };
  await offered(); button("Open once").click(); await settle();
  expect(prompt()?.textContent).toContain("Identity verification denied"); expect(button("Update and open")).toBeUndefined(); expect(button("Open once")).toBeUndefined();
  expect(boundary.send.mock.calls.map(([c]) => c.Execute.id)).toEqual(["folders.open", "hotlist.relocate"]);
});
it.each(["pending", "failed", "stale", "cancelled"] as const)("6.2 keeps committed Saved/Undo when nested open is %s and polls only the returned intent", async status => {
  confirmation = { status: "updated", mutation, open: { intent: "nested-intent", status, ...(status === "failed" ? { error: { kind: "Vfs" as const, reason: "Nested listing denied", action: null, target: null } } : {}) } };
  await offered(); button("Update and open").click(); await settle();
  if (status === "pending") { await new Promise(resolve => setTimeout(resolve, 35)); await settle(); }
  expect(document.querySelector('[data-testid="favorite-saved"]')?.textContent).toContain("Saved");
  expect(button("Undo")).toBeDefined();
  expect(boundary.send.mock.calls.find(([c]) => c.Execute.id === "hotlist.relocate")?.[0].Execute.args).toEqual({ id: favorite.id, token: offer.token, choice: "update_and_open", expected_revision: "store" });
  expect(boundary.query.mock.calls.filter(([q]) => q.FolderOpen).map(([q]) => q.FolderOpen.intent)).toEqual(status === "pending" ? ["nested-intent"] : []);
  button("Undo").click(); await settle();
  expect(boundary.send.mock.calls.find(([c]) => c.Execute.id === "hotlist.undo")?.[0].Execute.args).toEqual({ expected_revision: mutation.revision, mutation: { kind: "undo", token: mutation.undo_token } });
});
it("6.2 a pending submission consumes Escape/Cancel until its committed receipt is visible", async () => {
  let resolve!: (r: any) => void; const original = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation((c: any) => c.Execute.id === "hotlist.relocate" ? new Promise(yes => { resolve = yes; }) : original(c));
  const view = await offered(); button("Update and open").click(); await settle();
  press(prompt()!, "Escape"); button("Cancel").click(); await settle();
  expect(prompt()).not.toBeNull(); expect(view.cancelled).not.toHaveBeenCalled();
  resolve({ FavoriteRelocation: { status: "updated", mutation, open: { intent: "new-intent", status: "opened" } } }); await settle();
  expect(document.querySelector('[data-testid="favorite-saved"]')?.textContent).toContain("Saved");
});
it("6.2 adopts the original outside offer and pins an off-page favorite without dispatching hotlist.go again", async () => {
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation((q: any) => q.FolderSearch ? { FolderSearch: page(q.FolderSearch.query, [row("unrelated")]) } : original(q));
  const host = document.body.appendChild(document.createElement("div"));
  dispose = render(() => createComponent(HotlistOverlay, { capture: Promise.resolve(context), initialRelocation: { result: missing(), context, args: { id: favorite.id, mode: "other_new_tab" } }, onConfirm() {}, onCancel() {} } as any), host);
  await settle();
  expect(prompt()?.textContent).toContain(offer.candidate);
  expect(document.querySelector('[role="option"][aria-selected="true"]')?.textContent).toContain(favorite.name);
  expect(boundary.send.mock.calls).toEqual([]);
  expect(boundary.query.mock.calls.filter(([q]) => q.Favorite).map(([q]) => q.Favorite.id)).toEqual([favorite.id]);
});
it("6.2 ordinary missing repair retains Edit path and revision-checked Remove favorite", async () => {
  lookup = { ...missing(), relocation: undefined }; await offered();
  expect(button("Edit path")).toBeDefined(); button("Remove favorite").click(); await settle();
  expect(boundary.send.mock.calls.find(([c]) => c.Execute.id === "hotlist.remove")?.[0].Execute.args).toEqual({ expected_revision: "store", mutation: { kind: "remove", id: favorite.id } });
});
it("6.2 pending Open once reports opening, then its real failure, with no persistence receipt", async () => {
  confirmation = { status: "open_once", open: { intent: "pending-once", status: "pending" } };
  await offered(); button("Open once").click(); await settle();
  expect(document.querySelector('[data-testid="favorite-relocation-status"]')?.textContent).toContain("Opening once");
  expect(document.querySelector('[data-testid="favorite-relocation-status"]')?.textContent).not.toContain("Opened once");
  await new Promise(resolve => setTimeout(resolve, 35)); await settle();
  expect(document.body.textContent).toContain("Nested listing denied"); expect(button("Undo")).toBeUndefined();
});
it("6.2 a new activation owns its new offer and an older nested poll cannot revive old UI or lose Saved", async () => {
  let resolve!: (r: any) => void; const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation((q: any) => q.FolderOpen ? new Promise(yes => { resolve = yes; }) : original(q));
  confirmation = { status: "updated", mutation, open: { intent: "older-nested", status: "pending" } };
  const view = await offered(); button("Update and open").click(); await settle();
  await new Promise(resolve => setTimeout(resolve, 35));
  const newer = { ...offer, token: "new-offer-token", candidate: "C:/newer-candidate" };
  lookup = missing(newer); press(view.input, "Enter"); await settle();
  expect(prompt()?.textContent).toContain(newer.candidate);
  resolve({ FolderOpen: { intent: "older-nested", status: "opened" } }); await settle();
  expect(prompt()?.textContent).toContain(newer.candidate); expect(prompt()?.textContent).not.toContain("Folder opened");
  expect(document.querySelector('[data-testid="favorite-saved"]')?.textContent).toContain("Saved");
});
it("6.2 conflict Open once expires visibly and an expired choice never revives", async () => {
  vi.useFakeTimers();
  confirmation = { status: "revision_conflict", error: { kind: "Vfs", reason: "changed elsewhere", action: null, target: null }, open_once_available: true, expires_at: new Date(Date.now() + 1000).toISOString() };
  await offered(); button("Update and open").click(); await settle(); expect(button("Open once")).toBeDefined();
  await vi.advanceTimersByTimeAsync(1001); await settle();
  expect(button("Open once")).toBeUndefined(); expect(prompt()?.textContent).toContain("expired");
});
it("6.2 Undo conflict keeps the actual committed receipt and reports failure", async () => {
  const { CoreError } = await import("../coreError");
  await offered(); button("Update and open").click(); await settle();
  const original = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation((c: any) => c.Execute.id === "hotlist.undo" ? Promise.reject(new CoreError({ kind: "Vfs", reason: "Undo revision conflict", action: null, target: null })) : original(c));
  button("Undo").click(); await settle();
  expect(document.querySelector('[data-testid="favorite-saved"]')?.textContent).toContain("Saved");
  expect(document.body.textContent).toContain("Undo revision conflict");
});
it.each(["Enter", "2"])("6.2 quick-menu %s hands the original failed offer to the picker rather than announcing an open", async key => {
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation((q: any) => q.FolderQuickMenu ? { FolderQuickMenu: {
    store_revision: "store", store: { kind: "loaded" }, bindings: page({}).bindings, favorites_total: 1, favorites_shown: 1, favorites_omitted: 0,
    sections: [{ kind: "ungrouped", rows: [{ ...favorite, source: "favorites", quick_key: 2 }] }], quick_keys: [{ slot: 2, id: favorite.id, name: favorite.name }],
  } } : original(q));
  const send = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation(async (c: any) => c.Execute.id === "hotlist.go" ? { FolderOpen: lookup } : send(c));
  const host = document.body.appendChild(document.createElement("div")), origin = document.body.appendChild(document.createElement("button"));
  const adopted = vi.fn(), opened = vi.fn(), dismissed = vi.fn();
  dispose = render(() => createComponent(FavoritesQuickMenu, { capture: Promise.resolve(context), origin, anchor: () => origin.getBoundingClientRect(), initialFocus: "first", onDismiss: dismissed, onMore() {}, onOpened: opened, onRelocation: adopted } as any), host);
  await settle(); press(document.activeElement!, key); await settle();
  expect(adopted).toHaveBeenCalledExactlyOnceWith({ result: lookup, context, args: { id: favorite.id, context, mode: "current" } });
  expect(opened).not.toHaveBeenCalled(); expect(dismissed).toHaveBeenCalledExactlyOnceWith(false);
  expect(boundary.send.mock.calls.map(([c]) => c.Execute.id)).toEqual(["hotlist.go"]);
});
it("6.2 a favorites notification during submitted confirmation is refreshed after the persisted receipt", async () => {
  let resolve!: (r: any) => void; const originalSend = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation((c: any) => c.Execute.id === "hotlist.relocate" ? new Promise(yes => { resolve = yes; }) : originalSend(c));
  await offered(); button("Update and open").click(); await settle();
  const originalQuery = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation((q: any) => q.FolderSearch ? { FolderSearch: page(q.FolderSearch.query, [{ ...favorite, path: "C:/committed-target" }]) } : originalQuery(q));
  boundary.invalidate?.(); await settle();
  resolve({ FavoriteRelocation: confirmation }); await settle();
  expect(document.querySelector('[role="option"][aria-selected="true"]')?.textContent).toContain("committed-target");
  expect(document.querySelector('[data-testid="favorite-saved"]')?.textContent).toContain("Saved");
});
it("6.2 an adopted off-page row stays selected on bounded observation refresh", async () => {
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation((q: any) => q.FolderSearch ? { FolderSearch: page(q.FolderSearch.query, [row("unrelated")]) } : original(q));
  const host = document.body.appendChild(document.createElement("div"));
  dispose = render(() => createComponent(HotlistOverlay, { capture: Promise.resolve(context), initialRelocation: { result: missing(), context, args: { id: favorite.id } }, onConfirm() {}, onCancel() {} }), host);
  await settle(); boundary.invalidate?.(); await settle();
  expect(document.querySelector('[role="option"][aria-selected="true"]')?.textContent).toContain(favorite.name);
  expect(boundary.query.mock.calls.filter(([q]) => q.FolderSearch).every(([q]) => q.FolderSearch.query.len === 200)).toBe(true);
  button("Cancel").click(); await settle();
  const input = document.querySelector<HTMLInputElement>('[data-testid="favorites-search"]')!;
  input.value = "unrelated"; input.dispatchEvent(new Event("input", { bubbles: true })); await settle(); boundary.invalidate?.(); await settle();
  expect([...document.querySelectorAll('[role="option"]')].some(option => option.textContent?.includes(favorite.name))).toBe(false);
});
it("6.2 confirmation focus stays in the nested repair prompt, then reaches committed Undo", async () => {
  confirmation = { status: "revision_conflict", error: { kind: "Vfs", reason: "changed elsewhere", action: null, target: null }, open_once_available: true, expires_at: offer.expires_at };
  await offered(); button("Update and open").click(); await settle();
  expect(document.activeElement).toBe(button("Open once"));
  button("Cancel").click(); await settle();
  const input = document.querySelector<HTMLInputElement>('[data-testid="favorites-search"]')!;
  input.focus(); press(input, "Enter"); await settle();
  confirmation = { status: "updated", mutation, open: { intent: "opened", status: "opened" } };
  button("Update and open").click(); await settle();
  expect(document.activeElement).toBe(button("Undo"));
});
it("6.2 Undo reports restored metadata even if the original nested open finishes later", async () => {
  let resolve!: (r: any) => void; const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation((q: any) => q.FolderOpen ? new Promise(yes => { resolve = yes; }) : original(q));
  confirmation = { status: "updated", mutation, open: { intent: "undo-before-listing", status: "pending" } };
  await offered(); button("Update and open").click(); await settle(); await new Promise(resolve => setTimeout(resolve, 35));
  button("Undo").click(); await settle();
  resolve({ FolderOpen: { intent: "undo-before-listing", status: "opened" } }); await settle();
  expect(document.querySelector('[data-testid="favorite-saved"]')).toBeNull();
  expect(document.querySelector('[data-testid="favorite-relocation-status"]')?.textContent).toContain("Undone");
  expect(document.querySelector('[data-testid="favorite-relocation-status"]')?.textContent).not.toContain("Saved");
});
it("6.2 Remove uses the latest displayed revision after observation refresh", async () => {
  lookup = missing({ status: "not_found", favorite_id: favorite.id, limited_coverage: false }); await offered();
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => {
    const result = await original(q);
    return q.FolderSearch ? { FolderSearch: { ...result.FolderSearch, store_revision: "latest-visible-revision" } } : result;
  });
  boundary.invalidate?.(); await settle(); button("Remove favorite").click(); await settle();
  expect(boundary.send.mock.calls.find(([c]) => c.Execute.id === "hotlist.remove")?.[0].Execute.args.expected_revision).toBe("latest-visible-revision");
});
it("6.2 a committed relocation notifies the shell's pane refresh while keeping Saved/Undo in the picker", async () => {
  const host = document.body.appendChild(document.createElement("div")), landed = vi.fn(), closed = vi.fn();
  dispose = render(() => createComponent(HotlistOverlay, { capture: Promise.resolve(context), onConfirm: closed, onCancel() {}, onRelocationOpen: landed } as any), host);
  await settle(); press(document.querySelector('[data-testid="favorites-search"]')!, "Enter"); await settle();
  button("Update and open").click(); await settle();
  expect(landed).toHaveBeenCalledExactlyOnceWith({ intent: "nested-intent", status: "opened" });
  expect(closed).not.toHaveBeenCalled(); expect(button("Undo")).toBeDefined(); expect(document.querySelector('[data-testid="favorites-picker"]')).not.toBeNull();
});
it.each(["updated", "open_once"] as const)("6.2 nested typed relocation failure after %s is not announced as opened", async status => {
  const open: FolderOpenResult = { ...missing({ status: "not_found", favorite_id: favorite.id, limited_coverage: true }), intent: "nested-failed-lookup", error: { kind: "Vfs", reason: "Nested path missing", action: null, target: null } };
  confirmation = status === "updated" ? { status, mutation, open } : { status, open };
  await offered(); button(status === "updated" ? "Update and open" : "Open once").click(); await settle();
  const message = document.querySelector('[data-testid="favorite-relocation-status"]')?.textContent;
  expect(message).toContain("Nested path missing"); expect(message).not.toContain("Folder opened"); expect(message).not.toContain("Opened once");
  expect(!!button("Undo")).toBe(status === "updated");
});
