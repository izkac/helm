/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { Event as CoreEvent, FolderSearchWindow, Query, QueryResult } from "../generated/api";
import { projectButton, projectContext, projectKey, projectPlace, projectPickerFixture, savedPlace, settleProject } from "./projectPickerFixture";

const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn(), listeners: new Map<string, Set<(message: { payload: CoreEvent }) => void>>() }));
const copied = vi.hoisted(() => vi.fn(async (_text: string) => {}));
vi.mock("../clipboard/text", () => ({ writeClipboardText: copied }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("@tauri-apps/api/event", () => ({ listen: async (channel: string, callback: (message: { payload: CoreEvent }) => void) => {
  const callbacks = boundary.listeners.get(channel) ?? new Set(); callbacks.add(callback); boundary.listeners.set(channel, callbacks);
  return () => callbacks.delete(callback);
} }));
const { HotlistOverlay } = await import("./HotlistOverlay");
const { CoreError } = await import("../coreError");
let fixture: ReturnType<typeof projectPickerFixture>, dispose: (() => void) | undefined;
beforeEach(() => {
  boundary.listeners.clear(); fixture = projectPickerFixture(boundary); fixture.rows = [projectPlace];
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  copied.mockClear();
});
afterEach(() => { dispose?.(); document.body.replaceChildren(); vi.unstubAllGlobals(); });
async function mount() {
  const host = document.createElement("div"); document.body.append(host);
  const confirmed = vi.fn();
  dispose = render(() => createComponent(HotlistOverlay, { capture: Promise.resolve(projectContext), onConfirm: confirmed, onCancel: vi.fn() }), host);
  await settleProject();
  return { confirmed, search: document.querySelector<HTMLInputElement>('[data-testid="favorites-search"]')! };
}
function emit(pane: "left" | "right", revision = "changed") {
  for (const callback of boundary.listeners.get("quickthorn://listing") ?? []) callback({ payload: { ProjectPlacesChanged: { pane, revision } } });
}
/** The Project view, where the project's warning and its file action are. */
async function mountProject() {
  const mounted = await mount(); document.querySelector<HTMLButtonElement>('[data-view="project"]')!.click(); await settleProject();
  return mounted;
}
const searches = () => boundary.query.mock.calls.map(([q]) => q as Query).filter(q => typeof q !== "string" && "FolderSearch" in q);
const executed = (id: string) => boundary.send.mock.calls.map(([c]) => c).filter(c => c?.Execute?.id === id).map(c => c.Execute.args);
const option = () => document.querySelector<HTMLElement>('[id="folder-option-opaque-project-docs"]')!;
async function menu() { document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click(); await settleProject(); }

it("uses captured search context and performs no action or transfer destination lookup when selected", async () => {
  const { search } = await mount();
  expect(searches()[0]).toMatchObject({ FolderSearch: { query: { context: projectContext.source } } });
  projectKey(search, "ArrowDown"); await settleProject();
  expect(executed("folders.open")).toEqual([]);
  expect(boundary.query.mock.calls.some(([q]) => typeof q !== "string" && ("ResolveTransferDestination" in q || "ExportFiles" in q))).toBe(false);
  await menu();
  expect([...document.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.startsWith("Copy selection here"))?.disabled).toBe(true);
});

it.each([["current", "Open"], ["new_tab", "New tab"], ["other", "Other pane"], ["other_new_tab", "New tab in other pane"]] as const)("opens a pure Project place in %s by opaque identity and captured context", async (mode, label) => {
  await mount(); if (mode !== "current") await menu();
  projectButton(label)!.click(); await settleProject();
  expect(executed("folders.open")).toHaveLength(1);
  expect(executed("folders.open")[0]).toMatchObject({ context: projectContext, mode, destination: { project: projectPlace.id, context: projectContext, source: "favorites" } });
  expect(executed("folders.open")[0].destination).not.toHaveProperty("target");
  expect(executed("folders.open")[0].destination).not.toHaveProperty("favorite_id");
});

it("copies the display path without resolving or executing the display address", async () => {
  await mount(); await menu(); projectButton("Copy path")!.click(); await settleProject();
  expect(copied).toHaveBeenCalledWith(projectPlace.path);
  expect(executed("folders.resolve")).toEqual([]); expect(executed("folders.open")).toEqual([]);
});

it.each(["ProjectPlaceStale", "Vfs", { ProjectPlaceLinkRefused: { segment: "docs" } }])("keeps a typed project refusal inline, preserving the query and picker (%j)", async kind => {
  fixture.openReply = () => { throw new CoreError({ kind, reason: "Project place refused" } as never); };
  const { search, confirmed } = await mount(); search.value = "docs"; search.dispatchEvent(new Event("input", { bubbles: true })); await settleProject();
  projectKey(search, "Enter"); await settleProject();
  expect(option().nextElementSibling?.querySelector('[data-testid="project-row-error"]')?.textContent).toContain("Project place refused");
  expect(document.querySelector<HTMLDialogElement>("dialog")?.open).toBe(true);
  expect(search.value).toBe("docs"); expect(search.readOnly).toBe(false); expect(confirmed).not.toHaveBeenCalled();
  expect(document.querySelector('[data-testid="favorites-error"]')).toBeNull();
});

it("shows the invalid file through the captured source command", async () => {
  fixture.project.status = "invalid"; fixture.rows = [];
  await mountProject(); projectButton("Show places file")!.click(); await settleProject();
  expect(executed("hotlist.project_show_file")).toEqual([{ context: projectContext.source }]);
});

it("waits for durable Add before feedback, then re-queries the favorite-owned result", async () => {
  let save!: (result: QueryResult) => void;
  fixture.addReply = () => new Promise(resolve => { save = resolve; });
  await mount(); await menu();
  expect(projectButton("Add to favorites")).toBeDefined(); projectButton("Add to favorites")!.click(); await settleProject();
  expect(executed("hotlist.project_add_favorite")).toEqual([{ context: projectContext.source, id: projectPlace.id }]);
  expect(document.querySelector('[data-testid="favorite-saved"]')).toBeNull();
  fixture.rows = [{ ...projectPlace, id: "existing-personal", favorite_id: "existing-personal", name: "My original label", quick_key: 8, view: { hidden: "show" } }];
  save({ FavoriteMutation: { changed: false, revision: "store-2", record_id: "existing-personal" } } as QueryResult); await settleProject();
  expect(document.querySelector('[data-testid="favorite-saved"]')?.textContent).toContain("Already saved");
  expect(document.querySelector('[role="option"]')?.getAttribute("aria-label")).toContain("My original label");
  expect(document.querySelector('[role="option"]')?.getAttribute("aria-label")).toContain("Favorite");
  expect(executed("hotlist.add")).toEqual([]);
});

it("keeps a failed durable Add on its row with no saved feedback", async () => {
  fixture.addReply = async () => { throw new Error("Favorites store write failed"); };
  await mount(); await menu(); expect(projectButton("Add to favorites")).toBeDefined();
  projectButton("Add to favorites")!.click(); await settleProject();
  expect(option().nextElementSibling?.querySelector('[data-testid="project-row-error"]')?.textContent).toContain("Favorites store write failed");
  expect(document.querySelector('[data-testid="favorite-saved"]')).toBeNull();
});

it("favorite-owned merged rows keep their personal activation identity, keys and preset", async () => {
  fixture.rows = [{ ...projectPlace, id: "saved-docs", favorite_id: "saved-docs", name: "Personal docs", quick_key: 7, view: { hidden: "show" } }];
  const { search } = await mount();
  expect(document.querySelector('[role="option"]')?.textContent).toContain("Alt+7");
  projectKey(search, "Enter"); await settleProject();
  expect(executed("folders.open")[0].destination).toMatchObject({ favorite_id: "saved-docs", context: projectContext });
  expect(executed("folders.open")[0].destination).not.toHaveProperty("project");
});

it("Project-filtered favorite-owned rows retain the named root section and personal activation", async () => {
  fixture.rows = [{ ...projectPlace, id: "saved-docs", favorite_id: "saved-docs", name: "Personal docs" }];
  const { search } = await mount(); projectButton("Project")!.click(); await settleProject();
  expect(document.querySelector('[data-testid="favorites-section-project"]')?.textContent).toContain("quickthorn");
  projectKey(search, "Enter"); await settleProject();
  expect(executed("folders.open")[0].destination).toMatchObject({ favorite_id: "saved-docs", context: projectContext, source: "project" });
  expect(executed("folders.open")[0].destination).not.toHaveProperty("project");
});

it("re-queries only the invoking pane, retains identity across status changes and leaves a removed selection inert", async () => {
  fixture.rows = [savedPlace, projectPlace];
  fixture.searchReply = async page => ({ FolderSearch: { ...page, rows: fixture.rows } });
  const { search } = await mountProject(); projectKey(search, "ArrowDown"); await settleProject();
  const count = searches().length; emit("left"); await settleProject(); expect(searches()).toHaveLength(count);
  fixture.project = { ...fixture.project, status: "pending", revision: "project-2" }; fixture.rows = [savedPlace];
  emit("right"); await settleProject();
  expect(searches()).toHaveLength(count + 1);
  expect(document.querySelector('[data-testid="project-pending"]')).not.toBeNull();
  expect(document.querySelector('[aria-selected="true"]')).toBeNull();
  fixture.project = { ...fixture.project, status: "active", revision: "project-3" }; fixture.rows = [projectPlace, savedPlace];
  emit("right"); await settleProject();
  expect(document.querySelector('[aria-selected="true"]')?.id).toBe(option().id);
  expect(search.getAttribute("aria-activedescendant")).toBe(option().id);
  fixture.rows = [savedPlace, projectPlace]; fixture.revision = "search-new"; emit("right"); await settleProject();
  expect(option().getAttribute("aria-selected")).toBe("true");
  fixture.project.status = "invalid"; fixture.rows = [savedPlace]; emit("right"); await settleProject();
  projectKey(search, "Enter"); await settleProject(); expect(executed("folders.open")).toEqual([]);
});

it("ignores late superseded and disposed project responses", async () => {
  const { search } = await mount();
  let deliver!: (result: QueryResult) => void; let late!: FolderSearchWindow;
  fixture.searchReply = async page => { late = page; return new Promise(resolve => { deliver = resolve; }); };
  emit("right"); await settleProject();
  expect(deliver).toBeDefined();
  fixture.searchReply = null; fixture.rows = [savedPlace]; search.value = "personal"; search.dispatchEvent(new Event("input", { bubbles: true })); await settleProject();
  deliver({ FolderSearch: late }); await settleProject(); expect(document.querySelector('[id="folder-option-opaque-project-docs"]')).toBeNull();
  fixture.searchReply = async page => { late = page; return new Promise(resolve => { deliver = resolve; }); };
  emit("right"); await settleProject(); dispose?.(); dispose = undefined; document.body.replaceChildren();
  deliver({ FolderSearch: late }); await settleProject(); expect(document.body.children).toHaveLength(0);
  expect(boundary.listeners.get("quickthorn://listing")?.size).toBe(0);
});

it("refuses a Show places file response without a folder-open receipt", async () => {
  fixture.project.status = "invalid"; fixture.rows = []; fixture.showFileReply = () => null;
  const { confirmed } = await mountProject(); projectButton("Show places file")!.click(); await settleProject();
  expect(document.querySelector<HTMLDialogElement>("dialog")?.open).toBe(true); expect(confirmed).not.toHaveBeenCalled();
  expect(document.querySelector('[data-testid="favorites-error"]')?.textContent).toContain("expected a FolderOpen result");
});

it.each(["opened", "failed"] as const)("waits for Show places file's pending navigation before %s", async status => {
  fixture.project.status = "invalid"; fixture.rows = [];
  fixture.showFileReply = () => ({ FolderOpen: { intent: "show-file", status: "pending" } });
  let deliver!: (reply: QueryResult) => void;
  fixture.openPoll = () => new Promise(resolve => { deliver = resolve; });
  const { confirmed } = await mountProject(); projectButton("Show places file")!.click(); await settleProject();
  expect(document.querySelector<HTMLDialogElement>("dialog")?.open).toBe(true); expect(confirmed).not.toHaveBeenCalled();
  await vi.waitFor(() => expect(deliver).toBeDefined());
  deliver({ FolderOpen: { intent: "show-file", status, ...(status === "failed" ? { error: { kind: "Vfs", reason: "Places file disappeared" } } : {}) } } as QueryResult);
  await settleProject();
  expect(document.querySelector<HTMLDialogElement>("dialog")?.open).toBe(status !== "opened");
  if (status === "opened") expect(confirmed).toHaveBeenCalledTimes(1);
  else expect(document.querySelector('[data-testid="favorites-error"]')?.textContent).toContain("Places file disappeared");
});

it("cancels its Show places file intent when the picker is disposed", async () => {
  fixture.project.status = "invalid"; fixture.rows = [];
  fixture.showFileReply = () => ({ FolderOpen: { intent: "show-file", status: "pending" } });
  await mountProject(); projectButton("Show places file")!.click(); await settleProject(); dispose?.(); dispose = undefined; await settleProject();
  expect(executed("folders.cancel")).toContainEqual({ intent: "show-file" });
});
