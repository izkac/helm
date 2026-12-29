import { expect, it, vi } from "vitest";
import { PointerDrag } from "./pointerDrag";
const source = {source_id: 8, pane: "left" as const, tab: 1, generation: 2, fallback_index: 3};
const target = {pane: "right" as const, tab: 2, path: "/right"};
it("captures only after deliberate movement, including Shift held from pointer down", () => {
  const native = vi.fn(() => true), start = vi.fn(), over = vi.fn(), drop = vi.fn(), cancel = vi.fn();
  const drag = new PointerDrag({native, start, over, drop, cancel});
  drag.down(source, "Local", 10, 10);
  expect(native).not.toHaveBeenCalled();
  drag.move(12, 10, true, true, false, target);
  expect(native).not.toHaveBeenCalled();
  drag.move(30, 10, true, true, false, target);
  expect(native).toHaveBeenCalledExactlyOnceWith(source, "Local", 30, 10);
  expect(start).not.toHaveBeenCalled();
});
it("routes remote Shift drags internally without native calls and refuses changed destination", () => {
  const native = vi.fn(() => false), start = vi.fn(), over = vi.fn(), drop = vi.fn(), cancel = vi.fn();
  const drag = new PointerDrag({native, start, over, drop, cancel});
  drag.down(source, "Sftp", 10, 10);
  drag.move(30, 10, true, true, false, target);
  drag.up(true, false, target);
  expect(start).toHaveBeenCalledExactlyOnceWith({pane: "left", tab: 1, index: 3, generation: 2});
  expect(drop).toHaveBeenCalledWith(expect.objectContaining({pane: "right", shiftKey: true, ctrlKey: false}));
  drag.down(source, "Archive", 10, 10);
  drag.move(30, 10, true, false, false, target);
  drag.up(false, false, {...target, path: "/changed"});
  expect(drop).toHaveBeenCalledTimes(1);
  expect(cancel).toHaveBeenCalledTimes(1);
});
it("Escape cancels an internal gesture before its eventual mouse release", () => {
  const drop = vi.fn(), cancel = vi.fn();
  const drag = new PointerDrag({native: () => false, start: vi.fn(), over: vi.fn(), drop, cancel});
  drag.down(source, "Archive", 10, 10);
  drag.move(30, 10, true, true, false, target);
  expect(drag.key("Escape")).toBe(true);
  drag.up(true, false, target);
  expect(drop).not.toHaveBeenCalled();
  expect(cancel).toHaveBeenCalledTimes(1);
});
