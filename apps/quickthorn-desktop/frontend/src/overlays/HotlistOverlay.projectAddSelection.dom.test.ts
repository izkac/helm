/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { Event as CoreEvent, FolderSearchRow, Query, QueryResult } from "../generated/api";
import { local, projectButton, projectContext, projectKey, projectPlace, projectPickerFixture, settleProject } from "./projectPickerFixture";

const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn(), listeners: new Map<string, Set<(message: { payload: CoreEvent }) => void>>() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("@tauri-apps/api/event", () => ({ listen: async (channel: string, callback: (message: { payload: CoreEvent }) => void) => {
  const callbacks = boundary.listeners.get(channel) ?? new Set(); callbacks.add(callback); boundary.listeners.set(channel, callbacks);
  return () => callbacks.delete(callback);
} }));
const { HotlistOverlay } = await import("./HotlistOverlay");
const unrelated: FolderSearchRow = {
  ...projectPlace, id: "unrelated-project", name: "Other project docs", path: "/work/quickthorn/other",
  target: local("work", "quickthorn", "other"), project: { project_root: "/work/quickthorn", relative_target: "other" },
};
const saved: FolderSearchRow = {
  ...projectPlace, id: "returned-personal-id", favorite_id: "returned-personal-id", name: "Personal reference",
  quick_key: 8, view: { hidden: "show" },
};
let fixture: ReturnType<typeof projectPickerFixture>, dispose: (() => void) | undefined;
beforeEach(() => {
  boundary.listeners.clear(); fixture = projectPickerFixture(boundary); fixture.rows = [unrelated, projectPlace];
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.unstubAllGlobals(); });

const selected = () => document.querySelector<HTMLElement>('[role="option"][aria-selected="true"]');
const optionId = (id: string) => "folder-option-" + encodeURIComponent(id);
async function mount() {
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(HotlistOverlay, { capture: Promise.resolve(projectContext), onConfirm: vi.fn(), onCancel: vi.fn() }), host);
  await settleProject(); projectButton("Project")!.click(); await settleProject();
  const search = document.querySelector<HTMLInputElement>('[data-testid="favorites-search"]')!;
  search.value = "docs"; search.dispatchEvent(new Event("input", { bubbles: true })); await settleProject();
  projectKey(search, "ArrowDown"); await settleProject();
  expect(selected()?.id).toBe(optionId(projectPlace.id));
  return search;
}
async function add() {
  document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click(); await settleProject();
  projectButton("Add to favorites")!.click(); await settleProject();
}
function emit() {
  for (const callback of boundary.listeners.get("quickthorn://listing") ?? []) callback({ payload: { ProjectPlacesChanged: { pane: "right", revision: fixture.project.revision! } } });
}
function expectSavedSelection(search: HTMLInputElement) {
  expect(selected()?.id).toBe(optionId(saved.id));
  expect(selected()?.getAttribute("aria-label")).toContain(saved.name);
  expect(selected()?.getAttribute("aria-label")).toContain("Project");
  expect(selected()?.getAttribute("aria-label")).toContain("Favorite");
  expect(selected()?.textContent).toContain("Alt+8");
  expect(document.getElementById(optionId(unrelated.id))?.getAttribute("aria-selected")).toBe("false");
  expect(search.getAttribute("aria-activedescendant")).toBe(optionId(saved.id));
  expect(search.value).toBe("docs");
  const searches = boundary.query.mock.calls.map(([q]) => q as Query).filter(q => typeof q !== "string" && "FolderSearch" in q);
  expect(searches.at(-1)).toMatchObject({ FolderSearch: { query: { text: "docs", source: "project", context: projectContext.source } } });
}

it.each([true, false])("task 7.2 follows the durable returned Favorite owner after Project Add (changed=%s)", async changed => {
  let save!: (reply: QueryResult) => void;
  fixture.addReply = () => new Promise(resolve => { save = resolve; });
  const search = await mount(); await add();
  expect(boundary.send).toHaveBeenCalledWith({ Execute: { id: "hotlist.project_add_favorite", args: { context: projectContext.source, id: projectPlace.id } } });
  expect(document.querySelector('[data-testid="favorite-saved"]')).toBeNull();
  expect(selected()?.id).toBe(optionId(projectPlace.id));
  fixture.rows = [unrelated, saved];
  save({ FavoriteMutation: { changed, revision: "store-2", record_id: saved.id } }); await settleProject();
  expectSavedSelection(search);
  expect(document.querySelector('[data-testid="favorite-saved"]')?.textContent).toContain(changed ? "Saved" : "Already saved");
  projectKey(search, "Enter"); await settleProject();
  const opened = boundary.send.mock.calls.find(([command]) => command?.Execute?.id === "folders.open")?.[0].Execute.args;
  expect(opened).toMatchObject({ context: projectContext, destination: { favorite_id: saved.id, context: projectContext, source: "project" } });
  expect(opened.destination).not.toHaveProperty("project");
});

it.each([true, false])("task 7.2 retains the returned owner through pending/event refreshes (event before save=%s)", async eventBeforeSave => {
  let save!: (reply: QueryResult) => void;
  fixture.addReply = () => new Promise(resolve => { save = resolve; });
  const search = await mount(); await add();
  fixture.project = { ...fixture.project, status: "pending", revision: "pending" }; fixture.rows = [unrelated];
  if (eventBeforeSave) { emit(); await settleProject(); expect(selected()).toBeNull(); }
  save({ FavoriteMutation: { changed: true, revision: "store-2", record_id: saved.id } }); await settleProject();
  expect(selected()).toBeNull();
  if (!eventBeforeSave) { emit(); await settleProject(); expect(selected()).toBeNull(); }
  projectKey(search, "Enter"); await settleProject();
  expect(boundary.send.mock.calls.some(([command]) => command?.Execute?.id === "folders.open")).toBe(false);
  fixture.project = { ...fixture.project, status: "active", revision: "active" }; fixture.rows = [unrelated, saved];
  emit(); await settleProject(); expectSavedSelection(search);
});

it("task 7.2 keeps a failed Add selected with its inline error and no saved feedback", async () => {
  fixture.addReply = async () => { throw new Error("Favorites store write failed"); };
  const search = await mount(); await add();
  expect(selected()?.id).toBe(optionId(projectPlace.id));
  expect(selected()?.nextElementSibling?.querySelector('[data-testid="project-row-error"]')?.textContent).toContain("Favorites store write failed");
  expect(document.getElementById(optionId(unrelated.id))?.getAttribute("aria-selected")).toBe("false");
  expect(search.value).toBe("docs");
  expect(document.querySelector('[data-testid="favorite-saved"]')).toBeNull();
});
