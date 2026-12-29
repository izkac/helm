import { expect, it, vi } from "vitest";
import { PointerDrag } from "./pointerDrag";
import { NativeDragController } from "./nativeDrag";

it("records full pointer source identity once at the threshold, before any drop", () => {
  const source = { source_id: 23, pane: "right" as const, tab: 17, generation: 9, fallback_index: 2 };
  const capture = vi.fn();
  const deps = { native: () => false, start: vi.fn(), over: vi.fn(), drop: vi.fn(), cancel: vi.fn(), capture };
  const drag = new PointerDrag(deps);
  drag.down(source, "Sftp", 0, 0);
  drag.move(2, 0, true, false, false, null);
  expect(capture).not.toHaveBeenCalled();
  drag.move(20, 0, true, false, false, { kind: "control" });
  drag.move(30, 0, true, true, false, { kind: "favorite", id: "archive" });
  expect(capture).toHaveBeenCalledExactlyOnceWith(source, 1);
});

it("releases a prepared native capture when starting the OS drag fails", async () => {
  const cancel = vi.fn(async () => {});
  const deps = { prepare: vi.fn(async () => 51), start: vi.fn(async () => { throw new Error("start refused"); }),
    cancel, finish: vi.fn(), importFiles: vi.fn(), feedback: vi.fn(), message: vi.fn(), accepted: vi.fn() };
  const drag = new NativeDragController(deps);
  drag.begin({source_id: 2, pane: "left", tab: 1, generation: 3}, "Local", 1, 2);
  await vi.waitFor(() => expect(deps.message).toHaveBeenCalled());
  expect(cancel).toHaveBeenCalledExactlyOnceWith(51);
});

it("pointer pane drop and Escape release their captures, while favorite handoff owns its capture", () => {
  const cancelCapture = vi.fn(), drop = vi.fn();
  const source = {source_id: 5, pane: "left" as const, tab: 1, generation: 3};
  const target = {pane: "right" as const, tab: 2, path: "/out"};
  const deps = {native: () => false, start: vi.fn(), over: vi.fn(), drop, cancel: vi.fn(), cancelCapture};
  const drag = new PointerDrag(deps);
  drag.down(source, "Sftp", 0, 0); drag.move(10, 0, true, false, false, target); drag.up(false, false, target);
  expect(cancelCapture).toHaveBeenCalledExactlyOnceWith(1); expect(drop).toHaveBeenCalledTimes(1);
  drag.down(source, "Sftp", 0, 0); drag.move(10, 0, true, false, false, {kind: "control"}); drag.key("Escape");
  expect(cancelCapture).toHaveBeenLastCalledWith(2);
  drag.down(source, "Sftp", 0, 0); drag.move(10, 0, true, false, false, {kind: "control"}); drag.up(false, false, {kind: "favorite", id: "archive"});
  expect(cancelCapture).toHaveBeenCalledTimes(2);
});
