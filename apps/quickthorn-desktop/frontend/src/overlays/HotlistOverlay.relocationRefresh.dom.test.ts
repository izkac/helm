/** @vitest-environment jsdom */
import {afterEach, beforeEach, expect, it, vi} from "vitest";
import type {FolderOpenContext, FolderOpenMode, FolderOpenResult, HotlistRelocateResult} from "../generated/api";
const boundary = vi.hoisted(() => ({query: vi.fn(), send: vi.fn(), invalidate: undefined as (() => void) | undefined}));
vi.mock("../api", () => ({query: boundary.query}));
vi.mock("../coreCommandBridge", () => ({sendCoreCommand: boundary.send}));
vi.mock("../events", () => ({onFavoritesInvalidated: async (callback: () => void) => {boundary.invalidate = callback; return () => {};}, onProjectPlacesChanged: async () => () => {}}));
const {setup, picker, settle, button, page, row, context, press} = await import("./dynamicPickerFixture");
const {FolderPickerController} = await import("./folderPicker");
const {CoreError} = await import("../coreError");
const candidate = "C:/renamed-folder";
const favorite = row("native-health-regression");
const fresh: FolderOpenContext = {...context, source: {...context.source, route_generation: context.source.route_generation + 1}};
const missing: FolderOpenResult = {intent: "original", status: "failed", relocation: {status: "offered", favorite_id: favorite.id, candidate, token: "original-offer", expires_at: "2099-01-01T00:00:00Z"}};
const mutation = {changed: true, record_id: favorite.id, revision: "committed", undo_token: "own-undo"};
const stale = () => new CoreError({kind: "FolderTargetStale", target: null, reason: "The captured folder tab closed, moved, or navigated.", action: "Open Favorites again for the current tab."});
let moved: boolean;
let confirmation: HotlistRelocateResult;
let recapture: () => Promise<any>;
let dispose: (() => void) | undefined;
beforeEach(() => {
  setup(boundary); moved = false;
  confirmation = {status: "updated", mutation, open: {intent: "own-landed", status: "opened", tab: context.source.tab}};
  recapture = async () => ({FolderContext: fresh});
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => {
    if (q.FolderContext) return recapture();
    if (q === "Workspace") return {Workspace: {active_side: "left", left: {side: "left", active_tab: context.other.tab, tabs: [{tab: context.other.tab, path: "C:/unchanged-other"}]}, right: {side: "right", active_tab: fresh.source.tab, tabs: [{tab: fresh.source.tab, path: candidate}]}}};
    if (q.FolderSearch) {
      if (moved && q.FolderSearch.query.context.route_generation !== fresh.source.route_generation) throw stale();
      return {FolderSearch: page(q.FolderSearch.query, [{...favorite, path: moved ? candidate : favorite.path, health: moved ? {last_success: "2026-11-14", last_outcome: "success"} : {last_failure: "2026-11-14", last_failure_cause: "not_found", last_outcome: "failure"}}])};
    }
    if (q.FolderFavoriteDraft) {
      if (moved && q.FolderFavoriteDraft.source.route_generation !== fresh.source.route_generation) throw stale();
      return {FolderFavoriteDraft: {source: q.FolderFavoriteDraft.source, name: "Current folder", target: favorite.target, saved_id: moved ? favorite.id : null}};
    }
    return original(q);
  });
  boundary.send.mockImplementation(async (command: any) => {
    if (command.Execute.id === "folders.open") return {FolderOpen: missing};
    if (command.Execute.id === "hotlist.relocate") {moved = confirmation.status === "updated" || confirmation.status === "open_once"; return {FavoriteRelocation: confirmation};}
    if (command.Execute.id === "hotlist.undo") return {FavoriteMutation: mutation};
    return "Ok";
  });
});
afterEach(() => {dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.unstubAllGlobals(); vi.useRealTimers();});
async function offer() {const view = await picker(); dispose = view.dispose; press(view.input, "Enter"); await settle(); return view;}
function selected() {return document.querySelector('[role="option"][aria-selected="true"]');}
function controller() {
  const value = new FolderPickerController(context, () => {});
  dispose = () => value.dispose();
  return value;
}
it.each(["updated", "open_once"] as const)("6.3 retained picker refreshes recorded health and current draft after its own %s navigation", async status => {
  confirmation = status === "updated" ? confirmation : {status, open: {intent: "own-landed", status: "opened", tab: context.source.tab}};
  await offer(); button(status === "updated" ? "Update and open" : "Open once").click(); await settle();
  expect(selected()?.getAttribute("aria-label")).toContain("Opened");
  expect(selected()?.getAttribute("aria-label")).not.toContain("Couldn't open");
  expect(selected()?.textContent).not.toContain("Not found");
  expect(document.body.textContent).not.toContain("Open Favorites again");
  const reads = boundary.query.mock.calls.filter(([q]) => q.FolderFavoriteDraft);
  expect(reads.at(-1)?.[0].FolderFavoriteDraft.source).toEqual(fresh.source);
  expect(boundary.query.mock.calls.filter(([q]) => q.FolderContext).map(([q]) => q.FolderContext.pane)).toEqual([context.source.pane]);
  expect(boundary.send.mock.calls.find(([c]) => c.Execute.id === "folders.open")?.[0].Execute.args.context).toEqual(context);
  expect(!!button("Undo")).toBe(status === "updated");
});
it("6.3 prompt shows the captured pane inside the visible confirmation boundary", async () => {
  await offer();
  const caption = document.querySelector('[data-testid="favorite-relocation-prompt"] [data-testid="favorite-relocation-pane"]');
  expect(caption?.textContent).toBe("Right pane");
  expect(caption?.closest("[inert]")).toBeNull();
  expect(boundary.query.mock.calls.some(([q]) => q.FolderContext)).toBe(false);
});
it.each(["different tab", "different path", "changed opposite pane"])("6.3 successful receipt cannot rebase onto %s", async mismatch => {
  if (mismatch === "different tab") recapture = async () => ({FolderContext: {...fresh, source: {...fresh.source, tab: 999}}});
  if (mismatch === "changed opposite pane") recapture = async () => ({FolderContext: {...fresh, other: {...fresh.other, route_generation: fresh.other.route_generation + 1}}});
  if (mismatch === "different path") {
    const original = boundary.query.getMockImplementation()!;
    boundary.query.mockImplementation(async (q: any) => {
      const result = await original(q);
      if (q === "Workspace") result.Workspace.right.tabs[0].path = "C:/unrelated-user-navigation";
      return result;
    });
  }
  const value = controller(); await value.search("", "all"); await value.adoptRelocation(missing); await value.confirmRelocation("update_and_open"); await settle();
  expect(value.context).toEqual(context);
  expect(value.snapshot().relocation?.mutation).toEqual(mutation);
  expect(value.snapshot().context).toBeUndefined();
  expect(value.snapshot().error).toContain("Open Favorites again");
});
it("6.3 late recapture cannot replace a newer relocation owner", async () => {
  let resolve!: (value: any) => void;
  recapture = () => new Promise(yes => {resolve = yes;});
  const value = controller(); await value.search("", "all"); await value.adoptRelocation(missing);
  const pending = value.confirmRelocation("update_and_open"); await settle();
  expect(resolve).toBeDefined();
  await value.adoptRelocation({...missing, intent: "newer", relocation: {...missing.relocation!, status: "offered", token: "newer-offer", candidate: "C:/newer"} as any});
  resolve({FolderContext: fresh}); await pending; await settle();
  expect(value.context).toEqual(context);
  expect(value.snapshot().relocation?.observation).toMatchObject({token: "newer-offer"});
});
it.each(["query changes", "picker disposed"])("6.3 late recapture cannot replace context after %s", async change => {
  let resolve!: (value: any) => void;
  recapture = () => new Promise(yes => {resolve = yes;});
  const value = controller(); await value.search("", "all"); await value.adoptRelocation(missing);
  const pending = value.confirmRelocation("update_and_open"); await settle();
  expect(resolve).toBeDefined();
  if (change === "query changes") await value.search("new user query", "all"); else value.dispose();
  resolve({FolderContext: fresh}); await pending; await settle();
  expect(value.context).toEqual(context);
  expect(value.snapshot().text).toBe(change === "query changes" ? "new user query" : "");
});
it("6.3 an older draft failure cannot overwrite the refreshed successful context", async () => {
  let rejectOld!: (reason: Error) => void;
  const original = boundary.query.getMockImplementation()!;
  let holdOld = true;
  boundary.query.mockImplementation((q: any) => q.FolderFavoriteDraft && q.FolderFavoriteDraft.source.route_generation === context.source.route_generation && holdOld
    ? new Promise((_, reject) => {rejectOld = reject;}) : original(q));
  await offer(); holdOld = false; button("Update and open").click(); await settle();
  expect(rejectOld).toBeDefined(); rejectOld(Error("obsolete captured-tab failure")); await settle();
  expect(document.body.textContent).not.toContain("obsolete captured-tab failure");
  expect(selected()?.getAttribute("aria-label")).toContain("Opened");
});
it.each(["current", "other", "new_tab", "other_new_tab"] as FolderOpenMode[])("6.3 %s landing refresh preserves the captured origin and only renews its own changed tab", async mode => {
  const side = mode === "other" || mode === "other_new_tab" ? "left" : "right";
  const newTab = mode === "new_tab" || mode === "other_new_tab";
  const tab = newTab ? 123 : side === "right" ? context.source.tab : context.other.tab;
  const expected = newTab ? context : side === "right" ? fresh : {...context, other: {...context.other, route_generation: context.other.route_generation + 1}};
  confirmation = {status: "updated", mutation, open: {intent: "own-mode-landed", status: "opened", tab}};
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => {
    if (q.FolderContext) return {FolderContext: expected};
    if (q === "Workspace") return {Workspace: {
      active_side: side,
      right: {side: "right", active_tab: side === "right" ? tab : context.source.tab, tabs: [{tab: context.source.tab, path: side === "right" && !newTab ? candidate : favorite.path}, ...(newTab && side === "right" ? [{tab, path: candidate}] : [])]},
      left: {side: "left", active_tab: side === "left" ? tab : context.other.tab, tabs: [{tab: context.other.tab, path: side === "left" && !newTab ? candidate : "C:/other"}, ...(newTab && side === "left" ? [{tab, path: candidate}] : [])]},
    }};
    if (q.FolderSearch) {
      if (moved && JSON.stringify(q.FolderSearch.query.context) !== JSON.stringify(expected.source)) throw Error("Wrong captured origin after own mode");
      return {FolderSearch: page(q.FolderSearch.query, [{...favorite, health: {last_success: "2026-11-14", last_outcome: "success"}}])};
    }
    if (q.FolderFavoriteDraft) return {FolderFavoriteDraft: {source: q.FolderFavoriteDraft.source, target: favorite.target, name: "Folder"}};
    return original(q);
  });
  const value = controller(); await value.search("", "all"); await value.adoptRelocation(missing, false, mode); await value.confirmRelocation("update_and_open"); await settle();
  expect(value.context).toEqual(expected);
  expect(value.selected()?.health?.last_outcome).toBe("success");
  expect(value.context.source.tab).toBe(context.source.tab);
  expect(value.context.other.tab).toBe(context.other.tab);
  expect(value.snapshot().error).toBeNull();
});
it("6.3 pending own navigation retains original captures and defers invalidation until actual landing", async () => {
  vi.useFakeTimers();
  let resolve!: (result: any) => void;
  confirmation = {status: "updated", mutation, open: {intent: "pending-own", status: "pending", tab: context.source.tab}};
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation((q: any) => q.FolderOpen ? new Promise(yes => {resolve = yes;}) : original(q));
  const value = controller(); await value.search("", "all"); await value.adoptRelocation(missing);
  const searches = boundary.query.mock.calls.filter(([q]) => q.FolderSearch).length;
  const pending = value.confirmRelocation("update_and_open"); await settle(); await value.refresh();
  expect(value.context).toEqual(context);
  expect(boundary.query.mock.calls.filter(([q]) => q.FolderContext)).toHaveLength(0);
  expect(boundary.query.mock.calls.filter(([q]) => q.FolderSearch)).toHaveLength(searches);
  await vi.advanceTimersByTimeAsync(20); expect(resolve).toBeDefined();
  resolve({FolderOpen: {intent: "pending-own", status: "opened", tab: context.source.tab}});
  await pending; await settle();
  expect(value.context).toEqual(fresh);
  expect(value.selected()?.health?.last_outcome).toBe("success");
  expect(value.snapshot().relocation?.mutation).toEqual(mutation);
});
it("6.3 a delayed capture cannot adopt a later unrelated navigation in the same tab", async () => {
  let resolve!: (value: any) => void;
  let actualPath = candidate;
  recapture = () => new Promise(yes => {resolve = yes;});
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => {
    if (q.FolderFavoriteDraft) return {FolderFavoriteDraft: {source: q.FolderFavoriteDraft.source, target: favorite.target, name: "Current actual route"}};
    const result = await original(q);
    if (q === "Workspace") result.Workspace.right.tabs[0].path = actualPath;
    return result;
  });
  const value = controller(); await value.search("", "all"); await value.adoptRelocation(missing);
  const pending = value.confirmRelocation("update_and_open"); await settle(); expect(resolve).toBeDefined();
  actualPath = "C:/later-unrelated-route";
  resolve({FolderContext: {...fresh, source: {...fresh.source, route_generation: fresh.source.route_generation + 1}}});
  await pending; await settle();
  expect(value.context).toEqual(context);
  expect(value.snapshot().context).toBeUndefined();
  expect(value.snapshot().error).toContain("Open Favorites again");
  expect(value.snapshot().relocation?.mutation).toEqual(mutation);
});
