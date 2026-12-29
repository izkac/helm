import { expect, it, vi } from "vitest";
import { routeFilenameSearch } from "./filenameSearchRoute";
import type { FeedOutcome } from "./resolver";
const target = { pane: "left" as const, tab: 4, source_id: 8 };
const executed = (pane: "left" | "right"): FeedOutcome => ({kind:"executed",id:"cursor.quick_search",pane});
const candidate = { action: "text" as const, text: "a" };
it("lets explicit bindings own letters before searching", async () => {
  const execute = vi.fn();
  const result = await routeFilenameSearch(candidate, target, { executed, feed: async () => ({ kind: "executed", id: "file.copy" }), current: () => true, execute });
  expect(result).toEqual({ kind: "executed", id: "file.copy" }); expect(execute).not.toHaveBeenCalled();
});
it("forwards unbound text with its captured tab and source", async () => {
  const execute = vi.fn();
  expect(await routeFilenameSearch(candidate, target, { executed, feed: async () => ({ kind: "unbound", sequence: ["A"] }), current: () => true, execute })).toEqual({ kind: "executed", id: "cursor.quick_search", pane: "left" });
  expect(execute).toHaveBeenCalledWith({ ...candidate, ...target });
});
it("drops text whose focus, overlay or listing changed during chord resolution", async () => {
  let release!: (outcome: FeedOutcome) => void;
  let current = true; const execute = vi.fn();
  const pending = routeFilenameSearch(candidate, target, { executed, feed: () => new Promise(resolve => { release = resolve; }), current: () => current, execute });
  current = false; release({ kind: "unbound", sequence: ["A"] }); await pending;
  expect(execute).not.toHaveBeenCalled();
});
it("edits an active prefix and reports refused commands", async () => {
  const feed = vi.fn();
  const result = await routeFilenameSearch({ action: "backspace" }, target, { executed, feed, current: () => true, execute: async () => { throw new Error("stale"); } });
  expect(feed).not.toHaveBeenCalled(); expect(result).toMatchObject({ kind: "failed", message: "stale" });
});
it("opens Quick Filter seeded with Right Alt / Ctrl+Alt text when unbound, letting explicit chords win", async () => {
  const open = vi.fn(() => true);
  const execute = vi.fn();
  const bound = await routeFilenameSearch(null, null, {
    executed, feed: async () => ({ kind: "executed", id: "file.copy" }), current: () => true, execute,
    quickFilterSeed: { seed: "h", open },
  });
  expect(bound).toEqual({ kind: "executed", id: "file.copy" });
  expect(open).not.toHaveBeenCalled();
  const unbound = await routeFilenameSearch(null, null, {
    executed, feed: async () => ({ kind: "unbound", sequence: ["Ctrl+Alt+H"] }), current: () => true, execute,
    quickFilterSeed: { seed: "h", open },
  });
  expect(unbound).toEqual({ kind: "ignored" });
  expect(open).toHaveBeenCalledTimes(1);
  expect(execute).not.toHaveBeenCalled();
});
