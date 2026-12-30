/** @vitest-environment jsdom */
// folder-suggestions 9.2 / 9.3: the Suggested band, filter, accessible names and
// the per-row Forget / Never suggest / Add to favorites actions. Core owns order,
// bounds and outcomes; these tests drive the picker and read the DOM.
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { Command, FolderOpenContext, FolderSearchRow, FolderSuggestionsStatus, Query, QueryResult } from "../generated/api";

const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {}, onProjectPlacesChanged: async () => () => {} }));
const { HotlistOverlay } = await import("./HotlistOverlay");
const { CoreError } = await import("../coreError");

const context: FolderOpenContext = {
  source: { pane: "left", tab: 3, route_generation: 1 },
  other: { pane: "right", tab: 4, route_generation: 1 },
};
const local = (...names: string[]) => ({ kind: "local" as const, segments: names.map(value => ({ kind: "text" as const, value })) });
function row(id: string, name: string, path: string, extra: Partial<FolderSearchRow> = {}): FolderSearchRow {
  return { id, name, path, target: local(...path.split("/").filter(Boolean)), availability: { kind: "ready" },
    existing_tabs: [], recent: false, ...extra } as FolderSearchRow;
}
const favorite = row("fav-docs", "Docs", "/home/me/docs", { favorite_id: "fav-docs" });
const suggestedA = row("recent:a", "quickthorn", "/home/me/projects/quickthorn", { suggested: true });
const suggestedB = row("recent:b", "reports", "/home/me/work/reports", { suggested: true, recent: true });
const recentOnly = row("recent:c", "tmp-notes", "/home/me/notes", { recent: true });

let rows: FolderSearchRow[];
let status: FolderSuggestionsStatus;
let commands: Command[];
let forgetReply: (args: Record<string, unknown>) => unknown;
let openReply: () => unknown;
let disposers: (() => void)[] = [];

async function settle() { for (let i = 0; i < 40; i++) await Promise.resolve(); }
function host() { const element = document.createElement("div"); document.body.append(element); return element; }

beforeEach(() => {
  rows = [favorite, suggestedA, suggestedB, recentOnly];
  status = { kind: "enabled" };
  commands = [];
  forgetReply = () => { rows = rows.filter(item => item.id !== suggestedA.id); return { ForgetSuggestion: "forgotten" }; };
  openReply = () => ({ FolderOpen: { intent: "open-1", status: "opened", tab: 3 } });
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  boundary.query.mockReset(); boundary.send.mockReset();
  boundary.query.mockImplementation(async (request: Query): Promise<QueryResult> => {
    const q = request as Record<string, any>;
    if (q.FolderContext) return { FolderContext: context } as QueryResult;
    if (q.Commands) return { Commands: [] } as QueryResult;
    if (q.PlaceAvailability) return { PlaceAvailability: { add_both_panes: { state: "available" }, undo_open: { state: "unavailable", reasons: [] } } } as QueryResult;
    if (q.Hotlist) return { Hotlist: { entries: [], groups: [], revision: "store-1", offset: 0, total: 0, mutations_available: true } } as QueryResult;
    if (q.FolderFavoriteDraft) throw new Error("not savable in this fixture");
    if (q.FolderSuggestions) {
      const live = rows.filter(item => item.suggested && !item.favorite_id).length;
      return { FolderSuggestions: { records: [], total: live, more: false, epoch: 1, status } } as unknown as QueryResult;
    }
    if (q.FolderSearch) {
      const args = q.FolderSearch.query;
      const visible = args.source === "suggested" ? rows.filter(item => item.suggested && !item.favorite_id)
        : args.source === "favorites" && !args.text ? rows.filter(item => item.favorite_id) : rows;
      return { FolderSearch: { rows: visible, pairs: [], pairs_total: 0, groups: [], revision: "search", store_revision: "store-1",
        text: args.text, source: args.source, mode: "browse", generation: 0, path_input: false, offset: 0, more: false,
        total: visible.length, quick_keys: [],
        bindings: { open: "Enter", new_tab: "Ctrl+Enter", other: "Alt+Enter", quick_key_modifier: "Alt", copy_here: "F5", move_here: "F6" } } } as unknown as QueryResult;
    }
    throw new Error(`Unexpected query: ${JSON.stringify(request)}`);
  });
  boundary.send.mockImplementation(async (command: Command) => {
    commands.push(command);
    if (typeof command !== "string" && "Execute" in command) {
      const { id, args } = command.Execute as { id: string; args?: Record<string, unknown> };
      if (id === "folders.forget_suggestion") return forgetReply(args!);
      if (id === "folders.open") return openReply();
      if (id === "folders.cancel") return null;
      if (id === "folders.recent_clear") return { RecentFoldersCleared: { kind: "deleted" } };
      if (id === "hotlist.add") {
        rows = rows.map(item => item.id === suggestedA.id ? { ...item, suggested: false, favorite_id: "fav-new" } : item);
        return { FavoriteMutation: { changed: true, record_id: "fav-new", revision: "store-2", undo_token: "undo-1" } };
      }
    }
    throw new Error(`Unexpected command: ${JSON.stringify(command)}`);
  });
});
afterEach(() => { disposers.forEach(dispose => dispose()); disposers = []; document.body.replaceChildren(); vi.unstubAllGlobals(); });

async function picker() {
  const onSuggestionSettings = vi.fn();
  disposers.push(render(() => createComponent(HotlistOverlay, { pane: "left", capture: Promise.resolve(context),
    onConfirm: vi.fn(), onCancel: vi.fn(), onSuggestionSettings }), host()));
  await settle();
  return { onSuggestionSettings, search: document.querySelector<HTMLInputElement>('[data-testid="favorites-search"]')! };
}
const options = () => [...document.querySelectorAll<HTMLElement>('[role="option"]')];
function option(name: string): HTMLElement {
  const found = options().find(item => item.getAttribute("aria-label")?.startsWith(name + ","));
  expect(found, `option ${name}`).toBeDefined(); return found!;
}
const names = () => options().map(item => item.getAttribute("aria-label")!.split(",")[0]);
async function showSuggested() { document.querySelector<HTMLButtonElement>('[data-view="suggested"]')!.click(); await settle(); }
async function openFavorites() { document.querySelector<HTMLButtonElement>('[data-view="favorites"]')!.click(); await settle(); }
/** The picker on its Suggested view. */
async function suggestedPicker() { const shown = await picker(); await showSuggested(); return shown; }
const views = () => [...document.querySelectorAll<HTMLButtonElement>(".favorites-picker__sources button")].map(chip => chip.textContent);
function press(target: HTMLElement, key: string, init: KeyboardEventInit = {}) {
  target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init }));
}
const executed = (id: string) => commands.filter(c => typeof c !== "string" && "Execute" in c && c.Execute.id === id)
  .map(c => (c as { Execute: { args?: unknown } }).Execute.args);
async function selectByKeyboard(search: HTMLInputElement, name: string) {
  for (let i = 0; i < options().length && options().find(item => item.getAttribute("aria-selected") === "true") !== option(name); i++) {
    press(search, "ArrowDown"); await settle();
  }
  expect(option(name).getAttribute("aria-selected")).toBe("true");
}

it("lists only favorites until the Suggested view is chosen, which keeps the rank order", async () => {
  await picker();
  expect(names()).toEqual(["Docs"]); expect(option("Docs").getAttribute("aria-selected")).toBe("true");
  expect(views()).toEqual(["Favorites", "Recent", "Open tabs", "Suggested"]);
  expect(document.querySelector('[data-testid="why-suggested"]')).toBeNull();
  await showSuggested();
  expect(names()).toEqual(["quickthorn", "reports"]);
  expect(document.querySelector('[data-testid="why-suggested"]')).not.toBeNull();
  // Scores and visit counts are never shown.
  expect(document.querySelector("#favorites-results")!.textContent).not.toMatch(/\d+\.\d\d|visits?/i);
});

it("names the source, folder and full path for a Suggested row", async () => {
  await suggestedPicker();
  const name = option("quickthorn").getAttribute("aria-label")!;
  expect(name).toContain("Suggested");
  expect(name).toContain("/home/me/projects/quickthorn");
  expect(option("reports").getAttribute("aria-label")).toContain("Suggested · Recent");
});

it("renders no Suggested section, filter or badge when suggestions are off, inactive or empty", async () => {
  for (const off of [{ kind: "disabled_by_setting" }, { kind: "not_attached" }, { kind: "inactive_newer_version" }] as FolderSuggestionsStatus[]) {
    status = off; rows = [favorite, recentOnly];
    await picker();
    expect(views()).not.toContain("Suggested");
    expect(document.querySelector('[data-testid="favorites-section-suggested"]')).toBeNull();
    expect(document.querySelector("#favorites-results")!.textContent).not.toContain("Suggested");
    disposers.forEach(dispose => dispose()); disposers = []; document.body.replaceChildren();
  }
});

it("Why suggested? opens the suggestion settings", async () => {
  const { onSuggestionSettings } = await suggestedPicker();
  document.querySelector<HTMLButtonElement>('[data-testid="why-suggested"]')!.click();
  await settle();
  expect(onSuggestionSettings).toHaveBeenCalledTimes(1);
});

it("keyboard Forget removes the row, announces it, and leaves Enter inert until a deliberate selection", async () => {
  const { search } = await suggestedPicker();
  await selectByKeyboard(search, "quickthorn");
  press(search, "ContextMenu"); await settle();
  const forget = document.querySelector<HTMLButtonElement>('[data-testid="forget-suggestion"]')!;
  expect(forget).not.toBeNull();
  forget.click(); await settle();
  expect(executed("folders.forget_suggestion")).toEqual([{ path: suggestedA.target, exclude: false }]);
  expect(options().map(item => item.getAttribute("aria-label")!.split(",")[0])).not.toContain("quickthorn");
  expect(document.querySelector('[data-testid="suggestion-notice"]')?.textContent).toContain("Forgot suggestion quickthorn");
  press(search, "Enter"); await settle();
  expect(executed("folders.open")).toEqual([]);
});

it("Shift+F10 opens the same menu, and Never suggest sends the exclude flag", async () => {
  const { search } = await suggestedPicker();
  await selectByKeyboard(search, "quickthorn");
  press(search, "F10", { shiftKey: true }); await settle();
  document.querySelector<HTMLButtonElement>('[data-testid="never-suggest"]')!.click(); await settle();
  expect(executed("folders.forget_suggestion")).toEqual([{ path: suggestedA.target, exclude: true }]);
  expect(document.querySelector('[data-testid="suggestion-notice"]')?.textContent).toContain("will not be suggested again");
});

it("right-click opens the row menu for that row", async () => {
  await suggestedPicker();
  option("reports").dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
  await settle();
  expect(option("reports").getAttribute("aria-selected")).toBe("true");
  expect(document.querySelector('[data-testid="forget-suggestion"]')).not.toBeNull();
});

it("Add to favorites saves that exact folder and the row becomes a favorite", async () => {
  const { search } = await suggestedPicker();
  await selectByKeyboard(search, "quickthorn");
  press(search, "ContextMenu"); await settle();
  document.querySelector<HTMLButtonElement>('[data-testid="promote-suggestion"]')!.click(); await settle();
  expect(executed("hotlist.add")).toEqual([{ record: { id: "", name: "quickthorn", target: suggestedA.target }, expected_revision: "store-1" }]);
  await openFavorites();
  expect(option("quickthorn").getAttribute("aria-label")).toContain("Favorite");
  expect(option("quickthorn").getAttribute("aria-label")).not.toContain("Suggested");
});

it("a busy Forget keeps the row and shows the error on it, with no success notice", async () => {
  forgetReply = () => { throw new CoreError({ kind: "SuggestionsLockBusy", reason: "another process holds the suggestions store lock" } as never); };
  const { search } = await suggestedPicker();
  await selectByKeyboard(search, "quickthorn");
  press(search, "ContextMenu"); await settle();
  document.querySelector<HTMLButtonElement>('[data-testid="forget-suggestion"]')!.click(); await settle();
  expect(option("quickthorn")).toBeDefined();
  expect(option("quickthorn").nextElementSibling?.querySelector('[data-testid="suggestion-row-error"]')?.textContent).toContain("suggestions store lock");
  expect(document.querySelector('[data-testid="suggestion-notice"]')).toBeNull();
});

it("a missing Suggested folder offers Forget on the failure", async () => {
  openReply = () => ({ FolderOpen: { intent: "open-1", status: "failed", offer_forget: true,
    error: { kind: "NotFound", reason: "The folder no longer exists." } } });
  const { search } = await suggestedPicker();
  await selectByKeyboard(search, "quickthorn");
  press(search, "Enter"); await settle();
  const offer = document.querySelector<HTMLButtonElement>('[data-testid="missing-forget"]');
  expect(offer, "Forget offered on the missing-folder failure").not.toBeNull();
  offer!.click(); await settle();
  expect(executed("folders.forget_suggestion")).toEqual([{ path: suggestedA.target, exclude: false }]);
});

it("forgetting the last Suggested result in the Suggested filter keeps Enter inert after the fallback to Favorites", async () => {
  // Group-9 review: the fallback search re-selected the first row, so Enter
  // opened a folder nobody chose.
  rows = [favorite, suggestedA];
  const { search } = await picker();
  [...document.querySelectorAll<HTMLButtonElement>(".favorites-picker__sources button")].find(chip => chip.textContent === "Suggested")!.click();
  await settle();
  expect(options().map(item => item.getAttribute("aria-label")!.split(",")[0])).toEqual(["quickthorn"]);
  search.focus();
  press(search, "ContextMenu"); await settle();
  document.querySelector<HTMLButtonElement>('[data-testid="forget-suggestion"]')!.click(); await settle();
  expect(views()).not.toContain("Suggested");
  expect(options().some(item => item.getAttribute("aria-selected") === "true")).toBe(false);
  press(search, "Enter"); await settle();
  expect(executed("folders.open")).toEqual([]);
});

it("Never suggest announces a saved exclusion with pending disk removal", async () => {
  forgetReply = () => {
    rows = rows.filter(item => item.id !== suggestedA.id);
    return { ForgetSuggestion: "forgotten_and_excluded_purge_pending" };
  };
  const { search } = await suggestedPicker();
  await selectByKeyboard(search, "quickthorn");
  press(search, "ContextMenu"); await settle();
  document.querySelector<HTMLButtonElement>('[data-testid="never-suggest"]')!.click(); await settle();
  expect(document.querySelector('[data-testid="suggestion-notice"]')?.textContent)
    .toBe("Matching suggestions are hidden and will be removed at the next save. Choose another result to continue.");
  expect(options().map(item => item.getAttribute("aria-label")!.split(",")[0])).not.toContain("quickthorn");
});

it("labels a saved server row as a connection, visibly and in its accessible name (go-to-search 3.2)", async () => {
  rows = [...rows, row("connection:nas", "nas-backup", "/remote/sftp/nas", { connection: { kind: "sftp", connected: false } }),
    row("connection:office", "office-files", "/remote/smb/office", { connection: { kind: "smb", connected: true } })];
  const { search } = await picker(); search.value = "a"; search.dispatchEvent(new Event("input", { bubbles: true })); await settle();
  const connection = (name: string) => option(name).querySelector(".favorites-picker__cues")?.textContent;
  expect(option("nas-backup").getAttribute("aria-label")).toContain("SFTP connection");
  expect(connection("nas-backup")).toBe("SFTP connection");
  expect(connection("office-files")).toBe("SMB connection · connected");
  expect(connection("Docs")).toBe("");
  // Shown once: the visible label, not repeated in the source line (group 3 review).
  expect(option("nas-backup").textContent!.split("SFTP connection").length - 1).toBe(1);
});

it("says the saved list was deleted after Clear recent folders (go-to-search review)", async () => {
  await picker();
  option("Docs").dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
  await settle();
  const clear = [...document.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === "Clear recent folders");
  expect(clear, "Clear recent folders").toBeDefined();
  clear!.click();
  await settle();
  expect(executed("folders.recent_clear")).toHaveLength(1);
  expect(document.querySelector('[data-testid="recent-notice"]')?.textContent).toBe("Saved recent folders were deleted.");
});
