import { expect, it, vi } from "vitest";
import { PointerDrag } from "./pointerDrag";
it("routes an internal favorite gesture without pane ids, and closes it on drop or Escape", () => {
  const hover = vi.fn(), dropFavorite = vi.fn(), ended = vi.fn(), drop = vi.fn(), over = vi.fn();
  const drag = new PointerDrag({native: () => false, start: vi.fn(), over, drop, cancel: vi.fn(),
    favoriteHover: hover, favoriteDrop: dropFavorite, favoriteEnd: ended});
  const source = {source_id: 5, pane: "left" as const, tab: 7, generation: 3};
  drag.down(source, "Sftp", 0, 0);
  drag.move(20, 0, true, true, false, {kind: "control"});
  expect(hover).toHaveBeenCalledWith(expect.objectContaining({source, shift: true, target: {kind: "control"}}));
  drag.up(true, false, {kind: "favorite", id: "archive"});
  expect(dropFavorite).toHaveBeenCalledWith(expect.objectContaining({source, shift: true, target: {kind: "favorite", id: "archive"}}));
  expect(drop).not.toHaveBeenCalled(); expect(over).not.toHaveBeenCalled(); expect(ended).toHaveBeenCalled();
  drag.down(source, "Sftp", 0, 0); drag.move(20, 0, true, false, false, {kind: "control"});
  drag.key("Escape"); expect(ended).toHaveBeenCalledTimes(2);
});
it("updates stationary favorite feedback when modifiers change without restarting the gesture", () => {
  const hover = vi.fn();
  const drag = new PointerDrag({native: () => false, start: vi.fn(), over: vi.fn(), drop: vi.fn(), cancel: vi.fn(), favoriteHover: hover});
  drag.down({source_id: 5, pane: "left", tab: 7, generation: 3}, "Sftp", 0, 0);
  drag.move(20, 0, true, false, false, {kind: "favorite", id: "archive"});
  const gesture = hover.mock.calls[0]![0].gesture;
  drag.modifiers(true, false);
  expect(hover).toHaveBeenLastCalledWith(expect.objectContaining({gesture, shift: true, ctrl: false, target: {kind: "favorite", id: "archive"}}));
});
it("clears the favorite menu even when pointer drop dispatch fails", () => {
  const ended = vi.fn(); const drag = new PointerDrag({native: () => false, start: vi.fn(), over: vi.fn(), drop: vi.fn(), cancel: vi.fn(),
    favoriteDrop: () => { throw new Error("drop failed"); }, favoriteEnd: ended});
  drag.down({source_id: 5, pane: "left", tab: 7, generation: 3}, "Sftp", 0, 0);
  drag.move(20, 0, true, false, false, {kind: "control"});
  expect(() => drag.up(false, false, {kind: "favorite", id: "archive"})).toThrow("drop failed");
  expect(ended).toHaveBeenCalledTimes(1);
});
