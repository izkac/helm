/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import type { Query, QueryResult } from "../generated/api";
import { FavoriteDropMenuController } from "./favoriteDropMenu";

afterEach(() => vi.useRealTimers());

it("refuses a legacy page without cached destinations and never starts fallback bridge work", async () => {
  vi.useFakeTimers();
  const query = vi.fn(async (): Promise<QueryResult> => ({Hotlist: {entries: [{id: "legacy", name: "Archive", path: "/archive",
    target: {kind: "local", segments: []}, group_id: null}], offset: 0, total: 1, groups: [], revision: "old", mutations_available: true}}));
  const controller = new FavoriteDropMenuController({query, changed: vi.fn(), feedback: vi.fn(), message: vi.fn()});
  controller.hover(1, {kind: "control"}, false, 0, 0); vi.advanceTimersByTime(600);
  for (let i = 0; i < 100; i++) await Promise.resolve();
  expect(query).toHaveBeenCalledTimes(1);
  expect(controller.state.loading).toBe(false);
  expect(controller.destination("legacy")).toBeNull();
  expect(controller.refusal("legacy")).toMatch(/matching core/i);
  controller.finish();
});

it("11.2 makes the saved-order page usable with one bounded bridge observation", async () => {
  vi.useFakeTimers();
  const entries = Array.from({length: 1000}, (_, index) => {
    const target = {kind: "local", segments: [{kind: "text", value: `folder-${index}`}]};
    return {id: `favorite-${index}`, name: `Folder ${index}`, path: `/folder-${index}`, target,
      group_id: index % 2 === 0 ? "work" : null,
      destination: {target, display: `/folder-${index}`, editable_text: `/folder-${index}/`, availability: {kind: "available"}}};
  });
  const queries: Query[] = [], feedback = vi.fn();
  const controller = new FavoriteDropMenuController({
    query: async query => {
      queries.push(query);
      if (typeof query !== "string" && "Hotlist" in query) {
        const {offset = 0, len = 50} = query.Hotlist;
        return {Hotlist: {entries: entries.slice(offset, offset + len), total: entries.length, offset,
          groups: [{id: "work", name: "Work"}], revision: "current", mutations_available: true}} as QueryResult;
      }
      throw new Error("Per-entry bridge work is forbidden for a populated page");
    }, changed: vi.fn(), feedback, message: vi.fn(),
  });
  controller.hover(1, {kind: "control"}, false, 0, 0);
  vi.advanceTimersByTime(600);
  for (let i = 0; i < 100; i++) await Promise.resolve();
  expect(queries).toEqual([{Hotlist: {offset: 0, len: 50, expected_revision: undefined}}]);
  const page = entries.slice(0, 50);
  expect(controller.state.loading).toBe(false);
  expect(controller.state.rows.map(row => row.entry.id)).toEqual(page.map(row => row.id));
  expect(controller.state.groups).toEqual([{id: "work", name: "Work"}]);
  for (const entry of page) {
    expect(controller.destination(entry.id)).toEqual(entry.destination);
    controller.hover(1, {kind: "favorite", id: entry.id}, false, 0, 0);
    expect(feedback).toHaveBeenLastCalledWith(`Copy to ${entry.name}…`);
  }
  controller.finish();
});
