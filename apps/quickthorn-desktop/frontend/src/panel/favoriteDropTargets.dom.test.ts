/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { resolveDropTarget, FavoriteDropHover, favoriteEdge } from "./favoriteDropTargets";
afterEach(() => { document.body.replaceChildren(); vi.useRealTimers(); });
it("resolves stable favorites outside panes and refuses group headings before pane resolution", () => {
  document.body.innerHTML = '<button data-favorite-drop="control"><i></i></button><div data-favorite-drop="menu"><h3>Group</h3><div data-favorite-entry="stable-id"><span>Archive</span></div></div><div class="pane" data-side="right"></div>';
  const pane = vi.fn(() => ({pane: "right" as const, tab: 3, path: "/r"}));
  expect(resolveDropTarget(document.querySelector("i"), pane)).toEqual({kind: "control"});
  expect(resolveDropTarget(document.querySelector("span"), pane)).toEqual({kind: "favorite", id: "stable-id"});
  expect(resolveDropTarget(document.querySelector("h3"), pane)).toEqual({kind: "menu"});
  expect(pane).not.toHaveBeenCalled();
  expect(resolveDropTarget(document.querySelector(".pane"), pane)).toEqual({kind: "pane", destination: pane()});
});
it("opens on elapsed 600 without motion, cancels a passing hover, and gives 400ms leave grace", () => {
  vi.useFakeTimers(); const open = vi.fn(), close = vi.fn();
  const hover = new FavoriteDropHover({open, close});
  hover.over(1, {kind: "control"}); vi.advanceTimersByTime(599); expect(open).not.toHaveBeenCalled();
  hover.over(1, null); vi.advanceTimersByTime(1000); expect(open).not.toHaveBeenCalled();
  hover.over(2, {kind: "control"}); vi.advanceTimersByTime(600); expect(open).toHaveBeenCalledTimes(1);
  hover.over(2, {kind: "favorite", id: "a"}); hover.over(2, null); vi.advanceTimersByTime(399); expect(close).not.toHaveBeenCalled();
  hover.over(2, {kind: "menu"}); vi.advanceTimersByTime(400); expect(close).not.toHaveBeenCalled();
  hover.over(2, null); vi.advanceTimersByTime(400); expect(close).toHaveBeenCalledTimes(1);
});
it("finish cancels pending timers and clears an open menu", () => {
  vi.useFakeTimers(); const open = vi.fn(), close = vi.fn(); const hover = new FavoriteDropHover({open, close});
  hover.over(1, {kind: "control"}); hover.finish(); vi.advanceTimersByTime(600); expect(open).not.toHaveBeenCalled();
  hover.over(2, {kind: "control"}); vi.advanceTimersByTime(600); hover.over(2, null); hover.finish();
  expect(close).toHaveBeenCalledTimes(1); vi.advanceTimersByTime(1000); expect(close).toHaveBeenCalledTimes(1);
});
it("a new gesture cannot inherit dwell and edge zones use physical 24px bounds", () => {
  vi.useFakeTimers(); const open = vi.fn(); const hover = new FavoriteDropHover({open, close: vi.fn()});
  hover.over(1, {kind: "control"}); vi.advanceTimersByTime(599); hover.over(2, {kind: "control"});
  vi.advanceTimersByTime(1); expect(open).not.toHaveBeenCalled(); vi.advanceTimersByTime(599); expect(open).toHaveBeenCalledOnce();
  expect(favoriteEdge(123, {top: 100, bottom: 300})).toBe(-1);
  expect(favoriteEdge(124, {top: 100, bottom: 300})).toBe(0);
  expect(favoriteEdge(277, {top: 100, bottom: 300})).toBe(1);
  expect(favoriteEdge(301, {top: 100, bottom: 300})).toBe(0);
});
