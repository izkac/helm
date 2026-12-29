/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type {
  Command, FavoriteGroupSummary, FavoritePairSideRow, FavoriteViewPreset, FolderOpenContext, FolderSearchPairRow,
  PlaceAvailability, Query, QueryResult,
} from "../generated/api";

const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {}, onProjectPlacesChanged: async () => () => {} }));
const { HotlistOverlay } = await import("./HotlistOverlay");
const { placeFeedback } = await import("./placeFeedback");
const { CoreError } = await import("../coreError");

// The picker is opened from the RIGHT pane so a pair must not follow the invoking pane.
const context: FolderOpenContext = {
  source: { pane: "right", tab: 17, route_generation: 3 },
  other: { pane: "left", tab: 2, route_generation: 8 },
};
const local = (...names: string[]) => ({ kind: "local" as const, segments: names.map(value => ({ kind: "text" as const, value })) });
function side(side: "left" | "right", path: string, view?: FavoriteViewPreset): FavoritePairSideRow {
  return { side, path, target: local(...path.split("/").filter(Boolean)), availability: { kind: "ready" }, ...(view ? { view } : {}) };
}
const leftView: FavoriteViewPreset = { hidden: "show" };
const rightView: FavoriteViewPreset = { sort: { key: "mtime", direction: "desc" }, filter: ".jpg", landing: "newest-file" };
const pair: FolderSearchPairRow = {
  id: "pair-import", name: "Import to library",
  left: side("left", "/home/me/camera/import", leftView), right: side("right", "/srv/library/2026", rightView),
};
const folderView: FavoriteViewPreset = { sort: { key: "size", direction: "asc" } };
const folder = {
  id: "favorite-logs", favorite_id: "favorite-logs", name: "Logs", path: "/var/log", target: local("var", "log"),
  availability: { kind: "ready" }, existing_tabs: [], recent: false,
  view: folderView,
};
const groups: FavoriteGroupSummary[] = [
  { id: "work", name: "Work", eligible: 23, pairs: 1 },
  { id: "small", name: "Small", eligible: 3, pairs: 0 },
  { id: "empty", name: "Empty", eligible: 0, pairs: 0 },
];
const TAB_LIMIT = 16;
const available: PlaceAvailability = { add_both_panes: { state: "available" }, undo_open: { state: "unavailable", reasons: [{ kind: "no_receipt" }] } };
let availability: PlaceAvailability;
let goReply: ((args: Record<string, any>) => unknown) | undefined;
let groupReply: ((args: Record<string, any>) => unknown) | undefined;
let commands: Command[];
let disposers: (() => void)[] = [];
const STORE = "store-revision-7";

async function settle() { for (let i = 0; i < 40; i++) await Promise.resolve(); }
function host() { const element = document.createElement("div"); document.body.append(element); return element; }
function openResult(id: string) { return { PairOpen: { id, mode: "new_tabs", swapped: false, undo_available: true,
  left: { pane: "left", outcome: { kind: "opened", tab: 9 } }, right: { pane: "right", outcome: { kind: "opened", tab: 10 } } } }; }

beforeEach(() => {
  commands = []; availability = available; goReply = undefined; groupReply = undefined; placeFeedback.dismiss();
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  boundary.query.mockReset(); boundary.send.mockReset();
  boundary.query.mockImplementation(async (request: Query): Promise<QueryResult> => {
    if (typeof request === "string") throw new Error(`Unexpected query: ${request}`);
    const q = request as Record<string, any>;
    if (q.FolderContext) return { FolderContext: context };
    if (q.Commands) return { Commands: [] };
    if (q.PlaceAvailability) return { PlaceAvailability: availability };
    if (q.Favorite) return { Hotlist: { entries: [{ id: q.Favorite.id, name: q.Favorite.id === folder.id ? "Logs" : q.Favorite.id, path: "/var/log", target: folder.target, view: folderView }],
      groups: [], revision: STORE, offset: 0, total: 1, mutations_available: true } };
    if (q.Hotlist) return { Hotlist: { entries: [], groups: [], revision: STORE, offset: 0, total: 0, mutations_available: true } };
    if (q.FolderFavoriteDraft) throw new Error("Current folder is not savable in this fixture");
    if (q.FolderSearch) {
      const args = q.FolderSearch.query;
      return { FolderSearch: { rows: [folder], pairs: [pair], pairs_total: 1, groups, revision: "search", store_revision: STORE,
        text: args.text, source: args.source, mode: "browse", generation: 0, path_input: false, offset: 0, more: false, total: 1, quick_keys: [],
        bindings: { open: "Enter", new_tab: "Ctrl+Enter", other: "Alt+Enter", quick_key_modifier: "Alt", copy_here: "F5", move_here: "F6" } } } as QueryResult;
    }
    throw new Error(`Unexpected query: ${JSON.stringify(request)}`);
  });
  boundary.send.mockImplementation(async (command: Command) => {
    commands.push(command);
    if (typeof command !== "string" && "Execute" in command) {
      const { id, args } = command.Execute as { id: string; args?: Record<string, any> };
      if (id === "hotlist.go") return goReply ? goReply(args!) : openResult(args!.id);
      if (id === "hotlist.open_group" && groupReply) return groupReply(args!);
      if (id === "hotlist.open_group") return { GroupOpen: { group_id: args!.group_id, pane: "right", eligible: 3, entries: [], not_attempted: 0, skipped_pair_ids: [], skipped_pairs: 0, undo_available: true } };
      if (id === "hotlist.add") return { FavoriteMutation: { changed: true, record_id: "pair-new", revision: "store-revision-8", undo_token: "undo-add" } };
    }
    throw new Error(`Unexpected command: ${JSON.stringify(command)}`);
  });
});
afterEach(() => { disposers.forEach(dispose => dispose()); disposers = []; document.body.replaceChildren(); vi.unstubAllGlobals(); });

async function picker() {
  const confirmed = vi.fn(), cancelled = vi.fn();
  disposers.push(render(() => createComponent(HotlistOverlay, { pane: "right", capture: Promise.resolve(context), onConfirm: confirmed, onCancel: cancelled }), host()));
  await settle();
  return { confirmed, cancelled, search: document.querySelector<HTMLInputElement>('[data-testid="favorites-search"]')! };
}
function button(label: string): HTMLButtonElement {
  const found = [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent?.includes(label) || b.getAttribute("aria-label")?.includes(label));
  expect(found, `button ${label}`).toBeDefined(); return found!;
}
function option(name: string): HTMLElement {
  const found = [...document.querySelectorAll<HTMLElement>('[role="option"]')].find(o => o.getAttribute("aria-label")?.includes(name));
  expect(found, `option ${name}`).toBeDefined(); return found!;
}
function press(target: HTMLElement, key: string) { target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })); }
const executed = (id: string) => commands.filter(c => typeof c !== "string" && "Execute" in c && c.Execute.id === id)
  .map(c => (c as { Execute: { args?: unknown } }).Execute.args);

it("announces the record kind, both sides with their targets and each preset in a pair row's accessible name", async () => {
  await picker();
  const name = option("Import to library").getAttribute("aria-label")!;
  expect(name).toMatch(/^Pair, Import to library/);
  expect(name).toContain(`Left: ${pair.left.path}`);
  expect(name).toContain(`Right: ${pair.right.path}`);
  expect(name).toContain("Show hidden files");
  expect(name).toContain("Sort modified descending");
  expect(name).toContain('Filter ".jpg"');
  expect(name).toContain("Newest file");
  expect(name.indexOf(pair.left.path)).toBeLessThan(name.indexOf(pair.right.path));
  // The folder row keeps its own kind and does not read as a pair.
  expect(option("Logs").getAttribute("aria-label")).not.toMatch(/Pair/);
});

it("shows a concise preset summary on single-folder rows from the row itself, with no per-row lookup", async () => {
  await picker();
  expect(boundary.query.mock.calls.filter(([request]) => typeof request === "object" && "Favorite" in request)).toEqual([]);
  expect(option("Logs").getAttribute("aria-label")).toContain("Sort size ascending");
  expect(option("Logs").textContent).toContain("Sort size ascending");
});

const goArgs = [{ id: pair.id, context, pair_mode: "new_tabs" }];
function selectPairByKeyboard(search: HTMLInputElement) { press(search, "ArrowDown"); }

it("a single click opens the pair in new tabs with the exact gateway args", async () => {
  const { confirmed } = await picker();
  option("Import to library").click(); await settle();
  expect(executed("hotlist.go")).toEqual(goArgs);
  expect(confirmed).toHaveBeenCalledTimes(1);
});

it("Enter on a selected pair opens it in new tabs", async () => {
  const { confirmed, search } = await picker();
  selectPairByKeyboard(search); await settle();
  expect(option("Import to library").getAttribute("aria-selected")).toBe("true");
  press(search, "Enter"); await settle();
  expect(executed("hotlist.go")).toEqual(goArgs);
  expect(confirmed).toHaveBeenCalledTimes(1);
});

it("the Open button opens a selected pair in new tabs and names both destinations first", async () => {
  const { confirmed, search } = await picker();
  selectPairByKeyboard(search); await settle();
  const destinations = document.querySelector('[aria-label="Pair destinations"]')!.textContent!;
  expect(destinations).toContain(`Left pane: ${pair.left.path}`);
  expect(destinations).toContain(`Right pane: ${pair.right.path}`);
  expect(executed("hotlist.go")).toEqual([]);
  [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent === "Open")!.click(); await settle();
  expect(executed("hotlist.go")).toEqual(goArgs);
  expect(confirmed).toHaveBeenCalledTimes(1);
});

it("offers Open in current tabs and Open swapped, naming which pane receives which target before they run", async () => {
  const { search } = await picker();
  selectPairByKeyboard(search); await settle();
  button("More folder actions").click(); await settle();
  const current = button("Open in current tabs"), swapped = button("Open swapped");
  expect(current.textContent).toContain(`Left pane: ${pair.left.path}`);
  expect(current.textContent).toContain(`Right pane: ${pair.right.path}`);
  expect(swapped.textContent).toContain(`Left pane: ${pair.right.path}`);
  expect(swapped.textContent).toContain(`Right pane: ${pair.left.path}`);
  expect(executed("hotlist.go")).toEqual([]);
  swapped.click(); await settle();
  expect(executed("hotlist.go")).toEqual([{ id: pair.id, context, pair_mode: "new_tabs", swap: true }]);
});

it("Open in current tabs sends the current_tabs mode and no swap", async () => {
  const { search } = await picker();
  selectPairByKeyboard(search); await settle();
  button("More folder actions").click(); await settle();
  button("Open in current tabs").click(); await settle();
  expect(executed("hotlist.go")).toEqual([{ id: pair.id, context, pair_mode: "current_tabs" }]);
});

it("offers Open group as tabs with the eligible count and sends the invoking pane's capture", async () => {
  const { confirmed } = await picker();
  const open = button("Open group as tabs, Small");
  expect(open.getAttribute("aria-label")).toBe("Open group as tabs, Small, 3 folders in the right pane");
  expect(button("Open group as tabs, Empty").disabled).toBe(true);
  open.click(); await settle();
  expect(executed("hotlist.open_group")).toEqual([{ group_id: "small", context, accept_truncation: false }]);
  expect(confirmed).toHaveBeenCalledTimes(1);
});

it("asks before opening more than 16 tabs and creates nothing when cancelled", async () => {
  await picker();
  button("Open group as tabs, Work").click(); await settle();
  const ask = document.querySelector('[role="alertdialog"]')!;
  expect(ask.textContent).toContain(`first ${TAB_LIMIT} of ${groups[0]!.eligible}`);
  expect(executed("hotlist.open_group")).toEqual([]);
  button("Cancel").click(); await settle();
  expect(document.querySelector('[role="alertdialog"]')).toBeNull();
  expect(executed("hotlist.open_group")).toEqual([]);
  button("Open group as tabs, Work").click(); await settle();
  button(`Open first ${TAB_LIMIT}`).click(); await settle();
  expect(executed("hotlist.open_group")).toEqual([{ group_id: "work", context, accept_truncation: true }]);
});

it("Add both panes as pair captures both panes with the observed store revision", async () => {
  await picker();
  button("Add both panes as pair").click(); await settle();
  expect(executed("hotlist.add")).toEqual([{ both_panes: context, expected_revision: STORE }]);
  expect(document.querySelector('[data-testid="favorite-saved"]')?.textContent).toContain("Saved");
});

it("disables Add both panes with the pane that has no saved folder", async () => {
  availability = { ...available, add_both_panes: { state: "unavailable", reasons: [{ kind: "pane_not_durable", pane: "left" }] } };
  await picker();
  const add = button("Add both panes as pair");
  expect(add.disabled).toBe(true);
  const reason = document.getElementById(add.getAttribute("aria-describedby")!)!;
  expect(reason.textContent).toContain("left pane");
  add.click(); await settle();
  expect(executed("hotlist.add")).toEqual([]);
});

it("a pair that opened with a failed side closes the picker and publishes feedback naming that side", async () => {
  goReply = args => ({ PairOpen: { id: args.id, mode: "new_tabs", swapped: false, undo_available: true,
    left: { pane: "left", outcome: { kind: "opened", tab: 9 } },
    right: { pane: "right", outcome: { kind: "failed", tab: 10, error: { kind: "Vfs", target: "/srv/library/2026", reason: "connection lost", action: null } } } } });
  const { confirmed } = await picker();
  option("Import to library").click(); await settle();
  expect(confirmed).toHaveBeenCalledTimes(1);
  const model = placeFeedback.model()!;
  expect(model.kind).toBe("pair");
  expect(model.undoAvailable).toBe(true);
  expect(model.title).toContain(pair.name);
  const failed = model.lines.find(line => line.tone === "failed")!;
  expect(failed.text).toContain(`Right side (${pair.right.path}) in the right pane`);
  expect(failed.text).toContain("connection lost");
  expect(model.lines.find(line => line.tone === "ok")!.text).toContain(`Left side (${pair.left.path})`);
});

it("a synchronous pair failure keeps the picker, the query and the selection, and names the failing side", async () => {
  goReply = () => { throw new CoreError({ kind: { PairSideInvalid: { sides: ["right"] } }, target: "pair-import", reason: "The right folder no longer exists", action: "Repair the favorite" }); };
  const { confirmed, cancelled, search } = await picker();
  search.value = "import"; search.dispatchEvent(new Event("input", { bubbles: true })); await settle();
  option("Import to library").click(); await settle();
  expect(executed("hotlist.go")).toHaveLength(1);
  expect(confirmed).not.toHaveBeenCalled(); expect(cancelled).not.toHaveBeenCalled();
  expect(document.querySelector<HTMLDialogElement>('[data-testid="favorites-picker"]')!.open).toBe(true);
  expect(search.value).toBe("import");
  expect(option("Import to library").getAttribute("aria-selected")).toBe("true");
  const alert = document.querySelector('[data-testid="favorites-error"]')!.textContent!;
  expect(alert).toContain(`Right side (${pair.right.path}) cannot open`);
  expect(alert).not.toContain("Left side");
  expect(alert).toContain("The right folder no longer exists");
  expect(placeFeedback.model()).toBeNull();
  // The favorite can be repaired from the same alert, and Open can be tried again.
  expect(button("Repair favorite")).toBeDefined();
  goReply = undefined;
  [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent === "Open")!.click(); await settle();
  expect(confirmed).toHaveBeenCalledTimes(1);
});

it("a group that opened nothing stays in the picker with each entry's cause", async () => {
  groupReply = () => { throw new CoreError({ kind: { GroupNothingOpened: { eligible: 2, not_attempted: 0, skipped_pairs: 0, entries: [
    { id: "favorite-logs", outcome: { kind: "failed", error: { kind: "Vfs", target: "/var/log", reason: "not found", action: null } } },
    { id: "gone", outcome: { kind: "skipped", reason: { kind: "needs_repair", reason: "unresolved legacy target" } } },
  ] } }, target: "small", reason: "No entry of the group opened", action: null }); };
  const { confirmed } = await picker();
  button("Open group as tabs, Small").click(); await settle();
  expect(confirmed).not.toHaveBeenCalled();
  const failure = document.querySelector('[data-testid="place-failure"]')!.textContent!;
  expect(failure).toContain("Logs: failed, not found");
  expect(failure).toContain("gone: skipped, needs repair (unresolved legacy target)");
  expect(placeFeedback.model()).toBeNull();
});

it("a group opened with a missing entry publishes feedback and offers Undo open", async () => {
  groupReply = args => ({ GroupOpen: { group_id: args.group_id, pane: "right", eligible: 3, not_attempted: 0, skipped_pair_ids: [], skipped_pairs: 0, undo_available: true,
    entries: [{ id: "favorite-logs", outcome: { kind: "opened", tab: 4 } }, { id: "missing", outcome: { kind: "failed", error: { kind: "Vfs", target: "/m", reason: "not found", action: null } } }] } });
  const { confirmed } = await picker();
  button("Open group as tabs, Small").click(); await settle();
  expect(confirmed).toHaveBeenCalledTimes(1);
  const model = placeFeedback.model()!;
  expect(model.kind).toBe("group");
  expect(model.undoAvailable).toBe(true);
  expect(model.lines.map(line => line.text)).toContainEqual(expect.stringContaining("missing: failed, not found"));
});

// Core pages folders and pairs independently at the same offset: `total`/`more` describe
// folders and `pairs_total` describes pairs, so a pager must look at both.
const PAGE = 50;
function pagedSearch(folderCount: number, pairCount: number) {
  const folders = Array.from({ length: folderCount }, (_, index) => ({ ...folder, id: `folder-${index}`, favorite_id: `folder-${index}`, name: `Folder ${index}`, path: `/f/${index}` }));
  const pairs = Array.from({ length: pairCount }, (_, index) => ({ ...pair, id: `pair-${index}`, name: `Pair ${index}` }));
  const original = boundary.query.getMockImplementation()!;
  const seen: number[] = [];
  boundary.query.mockImplementation(async (request: Query) => {
    const q = request as Record<string, any>;
    if (!q.FolderSearch) return original(request);
    const { offset, len, text, source } = q.FolderSearch.query;
    seen.push(offset);
    const rows = folders.slice(offset, offset + len);
    return { FolderSearch: { rows, pairs: pairs.slice(offset, offset + len), pairs_total: pairs.length, groups: [], revision: "search", store_revision: STORE,
      text, source, mode: "browse", generation: 0, path_input: false, offset, more: offset + rows.length < folders.length, total: folders.length, quick_keys: [],
      bindings: { open: "Enter", new_tab: "Ctrl+Enter", other: "Alt+Enter", quick_key_modifier: "Alt", copy_here: "F5", move_here: "F6" } } } as QueryResult;
  });
  return seen;
}
const pager = (label: string) => {
  const found = [...document.querySelectorAll<HTMLButtonElement>(".favorites-picker__paging button")].find(b => b.textContent === label);
  expect(found, `pager ${label}`).toBeDefined(); return found!;
};
const pairNames = () => [...document.querySelectorAll('[role="option"]')].map(o => o.getAttribute("aria-label")!).filter(l => l.startsWith("Pair,"));

it.each([0, 3])("pages to the 51st pair when %i folder rows match and every pair is beyond the folders", async folderCount => {
  const offsets = pagedSearch(folderCount, PAGE + 1);
  await picker();
  expect(pairNames()).toHaveLength(PAGE);
  expect(document.querySelector(".favorites-picker__paging")!.textContent).toContain(`of ${PAGE + 1}`);
  expect(pager("Previous").disabled).toBe(true);
  expect(pager("Next").disabled).toBe(false);
  pager("Next").click(); await settle();
  expect(offsets.at(-1)).toBe(PAGE);
  expect(pairNames()).toEqual([expect.stringContaining(`Pair ${PAGE},`)]);
  expect(pager("Next").disabled).toBe(true);
  expect(pager("Previous").disabled).toBe(false);
  expect(document.querySelector(".favorites-picker__paging")!.textContent).toContain(`${PAGE + 1}–${PAGE + 1} of ${PAGE + 1}`);
});

it("still pages folders alone and shows no pager when nothing exceeds one page", async () => {
  pagedSearch(PAGE + 1, 2);
  await picker();
  expect(pager("Next").disabled).toBe(false);
  document.body.replaceChildren(); disposers.pop()!();
  pagedSearch(3, 2);
  await picker();
  expect(document.querySelector(".favorites-picker__paging")).toBeNull();
});

function withFavoriteCommands() {
  const original = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation(async (command: Command) => {
    if (typeof command !== "string" && "Execute" in command) {
      const { id } = command.Execute as { id: string };
      if (id === "hotlist.manage_open") { commands.push(command); return null; }
      if (id === "hotlist.remove") { commands.push(command); return { FavoriteMutation: { changed: true, record_id: null, revision: "store-revision-8", undo_token: "undo-remove" } }; }
    }
    return original(command);
  });
}
const pickerDialog = () => document.querySelector<HTMLDialogElement>('[data-testid="favorites-picker"]')!;
const managerDialog = () => document.querySelector<HTMLDialogElement>('[data-testid="favorites-manager"]');

it("UX-17 F2 renames the selected favorite in the manager, which replaces the picker instead of stacking", async () => {
  withFavoriteCommands();
  const { search, cancelled } = await picker();
  expect(search.getAttribute("aria-activedescendant")).toContain("favorite-logs");
  press(search, "F2"); await settle();

  expect(managerDialog()).not.toBeNull();
  expect(pickerDialog().classList.contains("favorites-picker--behind")).toBe(true);
  const name = document.querySelector<HTMLInputElement>("#favorite-name")!;
  expect(document.activeElement).toBe(name);
  expect(name.value).toBe("Logs");

  // Closing the manager brings the picker back, still open.
  [...managerDialog()!.querySelectorAll("button")].find(b => b.textContent === "Close")!.click(); await settle();
  expect(managerDialog()).toBeNull();
  expect(pickerDialog().classList.contains("favorites-picker--behind")).toBe(false);
  expect(pickerDialog().open).toBe(true);
  expect(cancelled).not.toHaveBeenCalled();
});

it("UX-17 Delete asks before removing the selected favorite; only Remove runs hotlist.remove", async () => {
  withFavoriteCommands();
  const { search } = await picker();
  search.value = "lo"; search.setSelectionRange(1, 1);
  press(search, "Delete"); await settle();
  // Caret inside the text: Delete edits the search, no prompt.
  expect(document.querySelector('[data-testid="favorite-remove-confirm"]')).toBeNull();

  search.setSelectionRange(2, 2);
  press(search, "Delete"); await settle();
  const prompt = document.querySelector('[data-testid="favorite-remove-confirm"]')!;
  expect(prompt.textContent).toContain("Logs");
  press(prompt as HTMLElement, "Escape"); await settle();
  expect(document.querySelector('[data-testid="favorite-remove-confirm"]')).toBeNull();
  expect(executed("hotlist.remove")).toEqual([]);

  search.setSelectionRange(2, 2);
  press(search, "Delete"); await settle();
  [...document.querySelectorAll<HTMLButtonElement>('[data-testid="favorite-remove-confirm"] button')].find(b => b.textContent === "Remove")!.click();
  await settle();
  expect(executed("hotlist.remove")).toEqual([{ expected_revision: STORE, mutation: { kind: "remove", id: "favorite-logs" } }]);
  expect(document.querySelector('[data-testid="favorite-undo"]')).not.toBeNull();
});

it("UX-17 the row menu offers Edit, Rename and Remove for a saved favorite", async () => {
  withFavoriteCommands();
  await picker();
  button("More folder actions").click(); await settle();
  const group = document.querySelector('[aria-label="Favorite actions"]')!;
  expect([...group.querySelectorAll("button")].map(b => b.textContent)).toEqual(["Edit favorite…", "Rename… F2", "Remove favorite… Del"]);
});

it("UX-17 Manage Favorites opened directly closes back to the pane, not to a picker behind it", async () => {
  withFavoriteCommands();
  const confirmed = vi.fn(), cancelled = vi.fn();
  disposers.push(render(() => createComponent(HotlistOverlay, { pane: "right", capture: Promise.resolve(context), initialManage: true, onConfirm: confirmed, onCancel: cancelled }), host()));
  await settle();
  expect(managerDialog()).not.toBeNull();
  expect(pickerDialog().classList.contains("favorites-picker--behind")).toBe(true);
  [...managerDialog()!.querySelectorAll("button")].find(b => b.textContent === "Close")!.click(); await settle();
  expect(pickerDialog().open).toBe(false);
});
