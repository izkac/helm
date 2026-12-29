/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import type { HotlistEntry, Query, QueryResult } from "../generated/api";
import { FavoriteDropMenuController, emptyFavoriteDropMenu, clampFavoriteDropMenu } from "./favoriteDropMenu";
import { FavoriteDropMenu } from "./FavoriteDropMenuView";
import { NativeDragController } from "./nativeDrag";
const target = {kind: "local" as const, segments: [{kind: "text" as const, value: "archive"}]};
const entries: HotlistEntry[] = Array.from({length: 103}, (_, i) => ({id: `stable-${i}`, name: `Favorite ${i}`, path: `/folder-${i}`, target, group_id: i < 2 ? "work" : null,
  destination: {target, display: `/resolved-stable-${i}`, editable_text: i === 1 ? null : `/resolved-stable-${i}/`,
    availability: i === 1 ? {kind: "not_connected", connection_id: "saved", label: "Saved"} : {kind: "available"}}}));
let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.useRealTimers(); });
async function settle() { for (let i = 0; i < 100; i++) await Promise.resolve(); }
function fixture(options: {empty?: boolean; pending?: boolean} = {}) {
  const queries: Query[] = [], feedback = vi.fn(), changed = vi.fn(); let release: ((r: QueryResult) => void) | undefined;
  const query = vi.fn(async (q: Query): Promise<QueryResult> => {
    queries.push(q);
    if (typeof q !== "string" && "Hotlist" in q) {
      if (options.pending) return new Promise(resolve => { release = resolve; });
      const all = options.empty ? [] : entries;
      const offset = q.Hotlist.offset ?? 0, len = q.Hotlist.len ?? 50;
      return {Hotlist: {entries: all.slice(offset, offset + len), offset,
        total: all.length, groups: [{id: "work", name: "Work"}], revision: "rev-3", mutations_available: true}};
    }
    throw new Error(`Unexpected query ${JSON.stringify(q)}`);
  });
  const controller = new FavoriteDropMenuController({query, changed, feedback, message: vi.fn()});
  return {controller, queries, feedback, changed, release: (r: QueryResult) => release!(r)};
}
it("springs to saved-order pages of 50 with inline typed copy/move/refusal feedback", async () => {
  vi.useFakeTimers(); const f = fixture();
  f.controller.hover(1, {kind: "control"}, false, 100, 50);
  vi.advanceTimersByTime(599); await settle(); expect(f.queries).toHaveLength(1);
  expect(f.controller.state.open).toBe(false); expect(f.controller.state.rows).toEqual([]);
  vi.advanceTimersByTime(1); await settle();
  expect(f.queries[0]).toEqual({Hotlist: {offset: 0, len: 50, expected_revision: undefined}});
  expect(f.controller.state.rows.map(row => row.entry.id)).toEqual(entries.slice(0, 50).map(row => row.id));
  const resolved = f.queries.filter(q => typeof q !== "string" && "ResolveTransferDestination" in q);
  expect(resolved).toHaveLength(0);
  expect(f.queries).toHaveLength(1);
  f.controller.hover(1, {kind: "favorite", id: entries[0]!.id}, false, 100, 100);
  expect(f.feedback).toHaveBeenLastCalledWith(`Copy to ${entries[0]!.name}…`);
  f.controller.hover(1, {kind: "favorite", id: entries[0]!.id}, true, 100, 100);
  expect(f.feedback).toHaveBeenLastCalledWith(`Move to ${entries[0]!.name}…`);
  f.controller.hover(1, {kind: "favorite", id: entries[1]!.id}, false, 100, 100);
  expect(f.feedback).toHaveBeenLastCalledWith(expect.stringMatching(/Open this folder first/));
  expect(f.controller.destination(entries[1]!.id)).toBeNull();
  expect(f.controller.destination(entries[0]!.id)?.editable_text).toBe(`/resolved-${entries[0]!.id}/`);
  f.controller.finish(); expect(f.controller.state.open).toBe(false); expect(f.feedback).toHaveBeenLastCalledWith(null);
});
it("renders actual stable rows and non-droppable groups, distinguishing paths and unavailable reasons without focus capture", async () => {
  vi.useFakeTimers(); const f = fixture(); const [snapshot, setSnapshot] = createSignal(emptyFavoriteDropMenu());
  f.changed.mockImplementation(setSnapshot);
  const host = document.createElement("div"); document.body.append(host);
  const input = document.createElement("input"); document.body.append(input); input.focus();
  dispose = render(() => createComponent(FavoriteDropMenu, {get snapshot() { return snapshot(); }, controller: f.controller}), host);
  f.controller.hover(4, {kind: "control"}, false, 0, 0); vi.advanceTimersByTime(600); await settle();
  expect(document.activeElement).toBe(input);
  const menu = document.querySelector('[data-favorite-drop="menu"]')!;
  const rows = [...menu.querySelectorAll<HTMLElement>("[data-favorite-entry]")];
  expect(rows.map(row => row.dataset.favoriteEntry)).toEqual(entries.slice(0, 50).map(row => row.id));
  expect(menu.querySelector("h3")?.textContent).toBe("Work");
  expect(menu.querySelector("h3")?.closest("[data-favorite-entry]")).toBeNull();
  expect(rows[0]!.textContent).toContain(entries[0]!.path);
  expect(rows[1]!.getAttribute("aria-disabled")).toBe("true");
  expect(rows[1]!.textContent).toMatch(/Open this folder first/);
  expect(menu.closest("dialog")).toBeNull(); f.controller.finish(); expect(document.querySelector('[data-favorite-drop="menu"]')).toBeNull();
});
it("shows the empty-folder save guidance and ignores late pages after a terminal path", async () => {
  vi.useFakeTimers(); const f = fixture({empty: true}); const [snapshot, setSnapshot] = createSignal(emptyFavoriteDropMenu());
  f.changed.mockImplementation(setSnapshot); const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(FavoriteDropMenu, {get snapshot() { return snapshot(); }, controller: f.controller}), host);
  f.controller.hover(1, {kind: "control"}, false, 0, 0); vi.advanceTimersByTime(600); await settle();
  expect(host.textContent).toMatch(/No favorites yet/); expect(host.textContent).toMatch(/Drop one folder on Favorites to save it/);
  const stale = fixture({pending: true}); stale.controller.hover(2, {kind: "control"}, false, 0, 0); vi.advanceTimersByTime(600);
  stale.controller.finish(); stale.release({Hotlist: {entries: entries.slice(0, 1), groups: [], offset: 0, total: 1, revision: "late", mutations_available: true}});
  await settle(); expect(stale.controller.state.open).toBe(false); expect(stale.controller.state.rows).toEqual([]); expect(stale.queries).toHaveLength(1);
});
it("auto-scrolls one physical row per100ms inside24px and loads next/previous bounded pages without redundant calls", async () => {
  vi.useFakeTimers(); const f = fixture(); f.controller.hover(1, {kind: "control"}, false, 0, 0); vi.advanceTimersByTime(600); await settle();
  const menu = document.createElement("div"); menu.getBoundingClientRect = () => ({top: 100, bottom: 300} as DOMRect);
  Object.defineProperties(menu, {clientHeight: {value: 200}, scrollHeight: {value: 600}}); menu.scrollTop = 400;
  f.controller.attach(menu); f.controller.hover(1, {kind: "menu"}, false, 0, 277);
  vi.advanceTimersByTime(99); expect(f.queries.filter(q => typeof q !== "string" && "Hotlist" in q)).toHaveLength(1);
  vi.advanceTimersByTime(1); await settle();
  expect(f.controller.state.offset).toBe(50); expect(f.controller.state.rows).toHaveLength(50);
  expect(f.queries.filter(q => typeof q !== "string" && "Hotlist" in q)).toEqual([
    {Hotlist: {offset: 0, len: 50, expected_revision: undefined}}, {Hotlist: {offset: 50, len: 50, expected_revision: "rev-3"}},
  ]);
  menu.scrollTop = 0; f.controller.hover(1, {kind: "menu"}, false, 0, 123); vi.advanceTimersByTime(100); await settle();
  expect(f.controller.state.offset).toBe(0);
  f.controller.hover(1, null, false, 0, 400); const before = f.queries.length; vi.advanceTimersByTime(400); await settle();
  expect(f.controller.state.open).toBe(false); expect(f.queries).toHaveLength(before);
});
it("clamps the anchored menu within a1024×768 window and a smaller resized viewport", () => {
  for (const viewport of [{width: 1024, height: 768}, {width: 320, height: 240}]) {
    const bounds = clampFavoriteDropMenu({left: 1000, right: 1100, top: 700, bottom: 740}, viewport);
    expect(bounds.left).toBeGreaterThanOrEqual(12); expect(bounds.top).toBeGreaterThanOrEqual(12);
    expect(bounds.left + bounds.width).toBeLessThanOrEqual(viewport.width - 12);
    expect(bounds.top + bounds.maxHeight).toBeLessThanOrEqual(viewport.height - 12);
  }
});
it("keeps the rendered scroll owner after availability updates and highlights the stable hovered row", async () => {
  vi.useFakeTimers(); const f = fixture(); const [snapshot, setSnapshot] = createSignal(emptyFavoriteDropMenu());
  const attached = vi.spyOn(f.controller, "attach");
  f.changed.mockImplementation(setSnapshot); const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(FavoriteDropMenu, {get snapshot() { return snapshot(); }, controller: f.controller}), host);
  f.controller.hover(1, {kind: "control"}, false, 0, 0); vi.advanceTimersByTime(600); await settle();
  expect(attached.mock.calls.map(call => call.map(element => element?.className))).toEqual([["toolbar-popover favorite-drop-menu", "favorite-drop-menu__entries"]]);
  const menu = host.querySelector<HTMLElement>('[data-favorite-drop="menu"]')!;
  const scroller = host.querySelector<HTMLElement>(".favorite-drop-menu__entries")!;
  menu.getBoundingClientRect = () => ({top: 100, bottom: 300} as DOMRect);
  scroller.getBoundingClientRect = () => ({top: 130, bottom: 270} as DOMRect);
  Object.defineProperties(scroller, {clientHeight: {value: 140}, scrollHeight: {value: 600}}); scroller.scrollTop = 460;
  f.controller.hover(1, {kind: "favorite", id: entries[0]!.id}, false, 10, 277);
  expect(host.querySelector(`[data-favorite-entry="${entries[0]!.id}"]`)?.classList.contains("favorite-drop-menu__entry--hover")).toBe(true);
  vi.advanceTimersByTime(100); await settle(); expect(f.controller.state.offset).toBe(50);
});
it.each(["drop", "end", "error", "dispose"] as const)("native %s closes the real menu and prevents pending page work from restarting timers", async kind => {
  vi.useFakeTimers(); const f = fixture({pending: true}); const importFiles = vi.fn();
  const native = new NativeDragController({prepare: vi.fn(), start: vi.fn(), cancel: vi.fn(async () => {}), finish: vi.fn(async () => {}), importFiles,
    feedback: vi.fn(), message: vi.fn(), accepted: vi.fn(),
    favoriteHover: (event, hit) => f.controller.hover(event.id, hit, false, event.x, event.y),
    favoriteDrop: () => f.controller.finish(), favoriteEnd: () => f.controller.finish()});
  const event = {id: 11, kind: "over" as const, x: 30, y: 40, withinQuickthorn: false, sourcePane: null, shift: false, ctrl: false};
  await native.event(event, {kind: "control"}); vi.advanceTimersByTime(600); expect(f.controller.state.open).toBe(true);
  if (kind === "dispose") native.dispose();
  else await native.event({...event, kind}, {kind: "favorite", id: entries[0]!.id});
  expect(f.controller.state.open).toBe(false); expect(f.feedback).toHaveBeenLastCalledWith(null);
  f.release({Hotlist: {entries: entries.slice(0, 50), groups: [], offset: 0, total: entries.length, revision: "late", mutations_available: true}});
  await settle(); vi.advanceTimersByTime(1000); expect(f.controller.state.open).toBe(false);
  expect(f.queries).toHaveLength(1); expect(importFiles).not.toHaveBeenCalled(); expect(vi.getTimerCount()).toBe(0);
});
it("discards a cancelled page before publishing inline availability", async () => {
  vi.useFakeTimers(); const pending: ((result: QueryResult) => void)[] = [];
  const query = vi.fn(async (): Promise<QueryResult> => {
    return new Promise(resolve => pending.push(resolve));
  });
  const controller = new FavoriteDropMenuController({query, changed: vi.fn(), feedback: vi.fn(), message: vi.fn()});
  controller.hover(1, {kind: "control"}, false, 0, 0); vi.advanceTimersByTime(600); await settle();
  expect(pending).toHaveLength(1); controller.finish();
  pending[0]!({Hotlist: {entries: entries.slice(0, 50), groups: [], offset: 0, total: entries.length, revision: "rev", mutations_available: true}});
  await settle(); expect(query).toHaveBeenCalledTimes(1); expect(controller.state.rows).toEqual([]);
});
