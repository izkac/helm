/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent, createSignal, Show } from "solid-js";
import { render } from "solid-js/web";
import type { Event as CoreEvent, FolderQuickMenu, FolderQuickMenuRow, FolderSearchSource, Query, QueryResult } from "../generated/api";
import { activeProject, projectContext, projectKey, projectPlace, projectPickerFixture, savedPlace, settleProject } from "./projectPickerFixture";

const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn(), listeners: new Map<string, Set<(message: { payload: CoreEvent }) => void>>() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("@tauri-apps/api/event", () => ({ listen: async (channel: string, callback: (message: { payload: CoreEvent }) => void) => {
  const callbacks = boundary.listeners.get(channel) ?? new Set(); callbacks.add(callback); boundary.listeners.set(channel, callbacks);
  return () => callbacks.delete(callback);
} }));
const { FavoritesQuickMenu } = await import("./FavoritesQuickMenu");
const { HotlistOverlay } = await import("./HotlistOverlay");
const { CoreError } = await import("../coreError");
let model: FolderQuickMenu, dispose: (() => void) | undefined, fixture: ReturnType<typeof projectPickerFixture>;
const quickRow = (row: typeof projectPlace, source: FolderSearchSource): FolderQuickMenuRow => ({ ...row, source });
const projectRows = Array.from({ length: 13 }, (_, index) => quickRow({ ...projectPlace, id: "opaque-project-" + index, name: "Place " + index }, "project"));
const cap = 12;
beforeEach(() => {
  boundary.listeners.clear();
  fixture = projectPickerFixture(boundary);
  const fallback = boundary.query.getMockImplementation()!;
  model = { store_revision: "r1", store: { kind: "loaded" }, bindings: { open: "Enter", new_tab: "Ctrl+Enter", other: "Alt+Enter", quick_key_modifier: "Alt" },
    favorites_total: 1, favorites_shown: 1, favorites_omitted: 0, project: activeProject(),
    sections: [
      { kind: "ungrouped", rows: [quickRow(savedPlace, "favorites")] },
      { kind: "project", name: "quickthorn", rows: projectRows.slice(0, cap), total: projectRows.length, omitted: projectRows.length - cap },
      { kind: "suggested", rows: [{ ...quickRow(savedPlace, "suggested"), id: "suggested", favorite_id: undefined, name: "Suggested folder" }] },
      { kind: "recent", rows: [{ ...quickRow(savedPlace, "recent"), id: "recent", favorite_id: undefined, name: "Recent folder" }] },
    ], quick_keys: [{ slot: 9, id: "hidden-favorite", name: "Hidden favorite" }] } as unknown as FolderQuickMenu;
  boundary.query.mockImplementation((request: Query): Promise<QueryResult> => typeof request !== "string" && "FolderQuickMenu" in request ? Promise.resolve({ FolderQuickMenu: model }) : fallback(request));
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.unstubAllGlobals(); });
async function mount(openPicker = false) {
  const origin = document.createElement("button"), host = document.createElement("div"); document.body.append(origin, host);
  const onMore = vi.fn(), onOpened = vi.fn(), onDismiss = vi.fn();
  dispose = render(() => {
    const [visible, setVisible] = createSignal(true), [source, setSource] = createSignal<FolderSearchSource>();
    return [createComponent(Show, { keyed: true, get when() { return visible(); }, get children() { return createComponent(FavoritesQuickMenu, {
      capture: Promise.resolve(projectContext), origin, anchor: () => origin.getBoundingClientRect(), initialFocus: "first",
      onMore: (...args) => { onMore(...args); if (openPicker) setSource(args[1] ?? "all"); },
      onOpened, onDismiss: value => { onDismiss(value); setVisible(false); },
    }); } }), createComponent(Show, { keyed: true, get when() { return source(); }, get children() { return createComponent(HotlistOverlay, {
      capture: Promise.resolve(projectContext), initialSource: source(), onConfirm: vi.fn(), onCancel: vi.fn(),
    }); } })];
  }, host);
  await settleProject(); return { onMore, onOpened, onDismiss };
}
const rowButton = (id: string) => document.querySelector<HTMLButtonElement>('[data-row-id="' + id + '"]')!;
const executed = (id: string) => boundary.send.mock.calls.map(([c]) => c).filter(c => c?.Execute?.id === id).map(c => c.Execute.args);

it("renders a bounded named Project section with relative targets, group, status and More count between saved and suggested rows", async () => {
  await mount();
  const groups = [...document.querySelectorAll('[role="group"]')];
  expect(groups.map(group => group.getAttribute("aria-label"))).toEqual(["Favorites", "Project · quickthorn", "Suggested", "Recent"]);
  const group = groups[1]!;
  expect(group.querySelectorAll('[data-row-id]')).toHaveLength(Math.min(cap, projectRows.length));
  expect(group.textContent).toContain(`More project places… (${projectRows.length - cap} more)`);
  expect(group.textContent).toContain(`${cap} of ${projectRows.length}`);
  const row = rowButton(projectRows[0]!.id);
  expect(row.getAttribute("aria-label")).toContain("Project"); expect(row.textContent).toContain("docs"); expect(row.textContent).toContain("Reference");
  expect(row.getAttribute("aria-description")).toContain("/work/quickthorn");
  expect(row.querySelector(".favorites-quick-menu__path")?.textContent).not.toBe(projectPlace.path);
});

it("Project More opens the Project-filtered picker for the original captured pane", async () => {
  const { onMore } = await mount(true);
  const more = document.querySelector<HTMLButtonElement>('[data-more="project"]'); expect(more).not.toBeNull();
  more!.focus(); projectKey(more!, "Enter"); await settleProject();
  expect(onMore).toHaveBeenCalledExactlyOnceWith(projectContext, "project");
  expect(boundary.query.mock.calls.map(([q]) => q).filter(q => typeof q !== "string" && "FolderSearch" in q).at(-1)).toMatchObject({ FolderSearch: { query: { source: "project", context: projectContext.source } } });
  expect(document.querySelector('[aria-pressed="true"]')?.textContent).toBe("Project");
});

it("ordinary More retains the All picker and captured pane", async () => {
  const { onMore } = await mount(true);
  const more = document.querySelector<HTMLButtonElement>('[data-more="true"]')!; more.click(); await settleProject();
  expect(onMore).toHaveBeenCalledExactlyOnceWith(projectContext);
  expect(document.querySelector('[aria-pressed="true"]')?.textContent).toBe("All");
});

it.each([["Enter", {}, "current"], ["Enter", { ctrlKey: true }, "new_tab"], ["Enter", { altKey: true }, "other"]] as const)("keyboard activation %s %j uses opaque Project identity and full captured context", async (key, mods, mode) => {
  const { onOpened } = await mount(); const button = rowButton(projectRows[0]!.id); button.focus(); projectKey(button, key, mods); await settleProject();
  const args = executed("folders.open")[0];
  expect(args).toMatchObject({ context: projectContext, mode, destination: { project: projectRows[0]!.id, context: projectContext } });
  expect(args.destination).not.toHaveProperty("target"); expect(onOpened).toHaveBeenCalledWith(mode === "other" ? "left" : "right");
});

it("a favorite-owned Project row keeps personal ID activation instead of project identity", async () => {
  model.sections = [{ kind: "project", name: "quickthorn", total: 1, omitted: 0, rows: [{ ...projectRows[0]!, favorite_id: "my-favorite", quick_key: 8, bindings: ["Ctrl+8"] }] }];
  boundary.send.mockImplementation(async command => command.Execute.id === "hotlist.go" ? { FolderOpen: { intent: "go", status: "opened", tab: 27 } } : null);
  await mount(); rowButton(projectRows[0]!.id).click(); await settleProject();
  expect(executed("hotlist.go")).toEqual([{ id: "my-favorite", context: projectContext, mode: "current" }]); expect(executed("folders.open")).toEqual([]);
});

it("link refusal preserves the quick menu and does not report navigation success", async () => {
  fixture.openReply = () => { throw new CoreError({ kind: { ProjectPlaceLinkRefused: { segment: "docs" } }, reason: "Project link refused" } as never); };
  const { onOpened, onDismiss } = await mount(); rowButton(projectRows[0]!.id).click(); await settleProject();
  expect(document.querySelector('[role="alert"]')?.textContent).toContain("Project link refused"); expect(onOpened).not.toHaveBeenCalled(); expect(onDismiss).not.toHaveBeenCalled();
});

it.each(["pending", "invalid"] as const)("%s Project state keeps the other bounded sections usable", async status => {
  model.project = { ...activeProject(), status, diagnostics: status === "invalid" ? [{ field: "file", message: "Invalid file" }] : [] };
  model.sections = model.sections.filter(section => section.kind !== "project") as FolderQuickMenu["sections"];
  await mount();
  expect(document.querySelector(status === "pending" ? '[data-testid="project-pending"]' : '[data-testid="project-warning"]')).not.toBeNull();
  expect(rowButton(savedPlace.id)).not.toBeNull(); expect(rowButton("suggested")).not.toBeNull(); expect(rowButton("recent")).not.toBeNull();
});

it("numeric slots remain the complete personal slot map, independent of Project rows", async () => {
  boundary.send.mockImplementation(async command => command.Execute.id === "hotlist.go" ? { FolderOpen: { intent: "go", status: "opened", tab: 27 } } : null);
  await mount(); const button = rowButton(projectRows[0]!.id); button.focus(); projectKey(button, "9"); await settleProject();
  expect(executed("hotlist.go")).toEqual([{ id: "hidden-favorite", context: projectContext, mode: "current" }]);
});

it("keyboard disclosure skips hidden warning actions, then shows the places file with captured context", async () => {
  model.project = { ...activeProject(), status: "invalid", diagnostics: [{ field: "file", message: "Invalid file" }] };
  model.sections = model.sections.filter(section => section.kind !== "project") as FolderQuickMenu["sections"];
  await mount();
  const summary = document.querySelector<HTMLElement>('[data-testid="project-warning"] summary')!;
  summary.focus(); projectKey(summary, "ArrowDown");
  expect(document.activeElement).toBe(rowButton(savedPlace.id));
  summary.focus(); projectKey(summary, "Enter"); await settleProject();
  expect(summary.closest("details")?.open).toBe(true);
  projectKey(summary, "ArrowDown"); await settleProject();
  expect(document.activeElement?.textContent).toBe("Show places file");
  projectKey(document.activeElement as HTMLElement, "Enter"); await settleProject();
  expect(executed("hotlist.project_show_file")).toEqual([{ context: projectContext.source }]);
});

it("keeps its observed rows under the pointer across invalidation and refuses the retained stale identity", async () => {
  const { onDismiss, onOpened } = await mount();
  const observed = rowButton(projectRows[0]!.id); observed.focus();
  model = { ...model, sections: [{ kind: "project", name: "replacement", total: 0, omitted: 0, rows: [] }] };
  for (const callback of boundary.listeners.get("quickthorn://listing") ?? []) callback({ payload: { ProjectPlacesChanged: { pane: "right", revision: "replaced" } } });
  await settleProject();
  expect(rowButton(projectRows[0]!.id)).toBe(observed); expect(document.activeElement).toBe(observed);
  expect(boundary.query.mock.calls.filter(([q]) => typeof q !== "string" && "FolderQuickMenu" in q)).toHaveLength(1);
  fixture.openReply = () => { throw new CoreError({ kind: "ProjectPlaceStale", reason: "Project place is stale" } as never); };
  observed.click(); await settleProject();
  expect(executed("folders.open")[0].destination).toEqual({ project: projectRows[0]!.id, context: projectContext });
  expect(document.querySelector('[role="alert"]')?.textContent).toContain("Project place is stale");
  expect(onDismiss).not.toHaveBeenCalled(); expect(onOpened).not.toHaveBeenCalled();
});

it("retains the quick menu until Show places file navigation settles and shows a late failure", async () => {
  model.project = { ...activeProject(), status: "invalid", diagnostics: [] };
  fixture.showFileReply = () => ({ FolderOpen: { intent: "show-file", status: "pending" } });
  let deliver!: (reply: QueryResult) => void; fixture.openPoll = () => new Promise(resolve => { deliver = resolve; });
  const { onDismiss, onOpened } = await mount();
  const summary = document.querySelector<HTMLElement>('[data-testid="project-warning"] summary')!; summary.click();
  document.querySelector<HTMLButtonElement>('[data-testid="project-warning"] button')!.click(); await settleProject();
  expect(onDismiss).not.toHaveBeenCalled(); expect(onOpened).not.toHaveBeenCalled();
  await vi.waitFor(() => expect(deliver).toBeDefined());
  deliver({ FolderOpen: { intent: "show-file", status: "failed", error: { kind: "Vfs", reason: "Places file disappeared" } } } as QueryResult); await settleProject();
  expect(document.querySelector('[role="alert"]')?.textContent).toContain("Places file disappeared");
  expect(onDismiss).not.toHaveBeenCalled(); expect(onOpened).not.toHaveBeenCalled();
});
