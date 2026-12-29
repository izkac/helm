/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import type { HotlistEntry, Query, QueryResult } from "../generated/api";
import { FavoriteDropMenuController, emptyFavoriteDropMenu } from "./favoriteDropMenu";
import { FavoriteDropMenu } from "./FavoriteDropMenuView";

const target = {kind: "local" as const, segments: [{kind: "text" as const, value: "archive"}]};
const entries: HotlistEntry[] = Array.from({length: 77}, (_, index) => ({
  id: `saved-${index}`, name: `Archive ${index}`, path: `/archive-${index}`, target, group_id: "work",
  destination: {target, display: `/archive-${index}`, editable_text: `/archive-${index}/`, availability: {kind: "available"}},
}));
const controllers: FavoriteDropMenuController[] = [];
let dispose: (() => void) | undefined;
afterEach(() => { controllers.splice(0).forEach(controller => controller.finish()); dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.useRealTimers(); });
async function settle() { for (let index = 0; index < 20; index++) await Promise.resolve(); }
function page(revision = "store-1", rows = entries.slice(0, 50)): QueryResult {
  return {Hotlist: {entries: rows, offset: 0, total: entries.length, revision, groups: [{id: "work", name: "Work"}], mutations_available: true}};
}
function fixture() {
  vi.useFakeTimers();
  const requests: {query: Query; resolve: (result: QueryResult) => void; reject: (error: Error) => void}[] = [];
  const changed = vi.fn(), feedback = vi.fn(), message = vi.fn();
  const query = vi.fn((query: Query): Promise<QueryResult> => new Promise((resolve, reject) => requests.push({query, resolve, reject})));
  const controller = new FavoriteDropMenuController({query, changed, feedback, message});
  controllers.push(controller);
  return {controller, requests, query, changed, feedback, message};
}

it("prepares one bounded page during continuous dwell and reveals no menu or rows before600ms", async () => {
  const f = fixture(); const [snapshot, setSnapshot] = createSignal(emptyFavoriteDropMenu()); f.changed.mockImplementation(setSnapshot);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(FavoriteDropMenu, {get snapshot() { return snapshot(); }, controller: f.controller}), host);
  f.controller.hover(1, {kind: "control"}, false, 10, 10);
  expect(f.requests.map(request => request.query)).toEqual([{Hotlist: {offset: 0, len: 50, expected_revision: undefined}}]);
  f.requests[0]!.resolve(page()); await settle();
  for (let index = 0; index < 5; index++) { vi.advanceTimersByTime(100); f.controller.hover(1, {kind: "control"}, false, 10, 10); }
  vi.advanceTimersByTime(99); await settle();
  expect(f.query).toHaveBeenCalledTimes(1);
  expect(f.controller.state).toEqual(emptyFavoriteDropMenu());
  expect(host.querySelector('[data-favorite-drop="menu"]')).toBeNull();
  expect(host.querySelectorAll('[data-favorite-entry]')).toHaveLength(0);
  expect(f.controller.destination(entries[0]!.id)).toBeNull();
  expect(f.feedback.mock.calls.every(([text]) => text === null || text === "Hold to open Favorites")).toBe(true);
  vi.advanceTimersByTime(1); await settle();
  expect(f.controller.state.open).toBe(true); expect(f.controller.state.loading).toBe(false);
  expect([...host.querySelectorAll('[data-favorite-entry]')].map(row => row.getAttribute("data-favorite-entry"))).toEqual(entries.slice(0, 50).map(entry => entry.id));
  expect([...host.querySelectorAll('[data-favorite-entry]')].every(row => row.getAttribute("aria-disabled") === "false")).toBe(true);
  expect(f.query).toHaveBeenCalledTimes(1);
});

it("discards a passing boundary and starts a fresh full dwell on reentry", async () => {
  const f = fixture(); f.controller.hover(1, {kind: "control"}, false, 0, 0);
  expect(f.requests).toHaveLength(1);
  vi.advanceTimersByTime(200); f.controller.hover(1, null, false, 0, 0);
  f.requests[0]!.resolve(page("abandoned")); await settle(); vi.advanceTimersByTime(1000);
  expect(f.controller.state).toEqual(emptyFavoriteDropMenu()); expect(f.message).not.toHaveBeenCalled();
  f.controller.hover(1, {kind: "control"}, false, 0, 0); expect(f.requests).toHaveLength(2);
  f.requests[1]!.resolve(page("reentered")); await settle(); vi.advanceTimersByTime(599);
  expect(f.controller.state.open).toBe(false); vi.advanceTimersByTime(1); await settle();
  expect(f.controller.state.revision).toBe("reentered"); expect(f.query).toHaveBeenCalledTimes(2);
});

it.each(["success", "error"])("finish discards a late prefetched %s without visible work", async outcome => {
  const f = fixture(); f.controller.hover(1, {kind: "control"}, false, 0, 0); expect(f.requests).toHaveLength(1);
  f.controller.finish();
  if (outcome === "success") f.requests[0]!.resolve(page()); else f.requests[0]!.reject(new Error("obsolete"));
  await settle(); vi.advanceTimersByTime(1000); await settle();
  expect(f.controller.state).toEqual(emptyFavoriteDropMenu()); expect(f.message).not.toHaveBeenCalled();
  expect(f.query).toHaveBeenCalledTimes(1); expect(vi.getTimerCount()).toBe(0);
});

it("a new gesture cannot inherit the old page or its elapsed dwell", async () => {
  const f = fixture(); f.controller.hover(1, {kind: "control"}, false, 0, 0); expect(f.requests).toHaveLength(1);
  vi.advanceTimersByTime(599); f.controller.hover(2, {kind: "control"}, false, 0, 0); expect(f.requests).toHaveLength(2);
  f.requests[0]!.resolve(page("old-gesture")); await settle(); vi.advanceTimersByTime(1);
  expect(f.controller.state.open).toBe(false);
  f.requests[1]!.resolve(page("current-gesture")); await settle(); vi.advanceTimersByTime(599); await settle();
  expect(f.controller.state.open).toBe(true); expect(f.controller.state.revision).toBe("current-gesture");
  expect(f.query).toHaveBeenCalledTimes(2);
});

it("a slow preparation opens only the ordinary loading menu after600 and never duplicates the query", async () => {
  const f = fixture(); f.controller.hover(1, {kind: "control"}, false, 0, 0); expect(f.requests).toHaveLength(1);
  vi.advanceTimersByTime(600); await settle();
  expect(f.controller.state.open).toBe(true); expect(f.controller.state.loading).toBe(true); expect(f.controller.state.rows).toEqual([]);
  expect(f.query).toHaveBeenCalledTimes(1);
  f.requests[0]!.resolve(page()); await settle();
  expect(f.controller.state.loading).toBe(false); expect(f.controller.state.rows.map(row => row.entry.id)).toEqual(entries.slice(0, 50).map(entry => entry.id));
  expect(f.query).toHaveBeenCalledTimes(1);
});

it("retains an early failure privately until spring and suppresses a failure after leaving", async () => {
  const f = fixture(); f.controller.hover(1, {kind: "control"}, false, 0, 0); expect(f.requests).toHaveLength(1);
  f.requests[0]!.reject(new Error("current favorite failure")); await settle();
  expect(f.controller.state).toEqual(emptyFavoriteDropMenu()); expect(f.message).not.toHaveBeenCalled();
  vi.advanceTimersByTime(600); await settle(); expect(f.controller.state.open).toBe(false);
  expect(f.message).toHaveBeenCalledExactlyOnceWith("Error: current favorite failure");
  f.controller.hover(2, {kind: "control"}, false, 0, 0); expect(f.requests).toHaveLength(2);
  f.controller.hover(2, null, false, 0, 0); f.requests[1]!.reject(new Error("abandoned failure")); await settle(); vi.advanceTimersByTime(600);
  expect(f.message).toHaveBeenCalledTimes(1); expect(f.controller.state.open).toBe(false);
});

it("a late abandoned page cannot replace the current pending preparation", async () => {
  const f = fixture(); f.controller.hover(1, {kind: "control"}, false, 0, 0); expect(f.requests).toHaveLength(1);
  f.controller.hover(1, null, false, 0, 0); f.controller.hover(1, {kind: "control"}, false, 0, 0); expect(f.requests).toHaveLength(2);
  vi.advanceTimersByTime(600); await settle(); f.requests[0]!.resolve(page("stale")); await settle();
  expect(f.controller.state.loading).toBe(true); expect(f.controller.state.rows).toEqual([]);
  f.requests[1]!.resolve(page("current")); await settle();
  expect(f.controller.state.revision).toBe("current"); expect(f.query).toHaveBeenCalledTimes(2);
});

it("keeps only the bounded advisory page for this boundary and obtains a new revision on the next", async () => {
  const f = fixture(); f.controller.hover(1, {kind: "control"}, false, 0, 0); expect(f.requests).toHaveLength(1);
  f.requests[0]!.resolve(page("observed-during-dwell", entries)); await settle(); vi.advanceTimersByTime(600); await settle();
  expect(f.controller.state.revision).toBe("observed-during-dwell"); expect(f.controller.state.rows).toHaveLength(50);
  f.controller.finish(); f.controller.hover(2, {kind: "control"}, false, 0, 0); expect(f.requests).toHaveLength(2);
  f.requests[1]!.resolve(page("new-observation", entries.slice(1, 51))); await settle(); vi.advanceTimersByTime(600); await settle();
  expect(f.controller.state.revision).toBe("new-observation"); expect(f.controller.state.rows[0]!.entry.id).toBe(entries[1]!.id);
});
