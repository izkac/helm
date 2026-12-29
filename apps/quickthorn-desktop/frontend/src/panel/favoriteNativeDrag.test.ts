import { expect, it, vi } from "vitest";
import { NativeDragController } from "./nativeDrag";
it("routes native favorites without importing or inventing a pane, clearing old feedback first", async () => {
  const order: string[] = [], importFiles = vi.fn(), favoriteDrop = vi.fn(), finish = vi.fn();
  const drag = new NativeDragController({prepare: vi.fn(), start: vi.fn(), cancel: vi.fn(), finish,
    importFiles, feedback: () => order.push("clear"), message: vi.fn(), accepted: vi.fn(),
    favoriteHover: (_event, target) => { if (target) order.push("favorite"); }, favoriteDrop});
  const event = {id: 4, kind: "over" as const, x: 3, y: 4, withinQuickthorn: false, sourcePane: null, shift: true, ctrl: false};
  await drag.event(event, {kind: "control"}); expect(order).toEqual(["clear", "favorite"]);
  await drag.event({...event, kind: "drop", paths: ["/source"]}, {kind: "favorite", id: "stable"});
  expect(favoriteDrop).toHaveBeenCalledWith(expect.objectContaining({id: 4}), {kind: "favorite", id: "stable"});
  expect(importFiles).not.toHaveBeenCalled(); expect(finish).not.toHaveBeenCalled();
});
it("a newer favorite gesture cannot be overwritten by late motion from the previous gesture", async () => {
  const hover = vi.fn();
  const drag = new NativeDragController({prepare: vi.fn(), start: vi.fn(), cancel: vi.fn(), finish: vi.fn(), importFiles: vi.fn(),
    feedback: vi.fn(), message: vi.fn(), accepted: vi.fn(), favoriteHover: hover});
  const event = {id: 4, kind: "over" as const, x: 3, y: 4, withinQuickthorn: false, sourcePane: null, shift: false, ctrl: false};
  await drag.event(event, {kind: "control"}); await drag.event({...event, id: 5}, {kind: "control"});
  await drag.event(event, null);
  expect(hover).toHaveBeenCalledTimes(2);
});
it("clears a native menu immediately at drop dispatch and never clears a newer menu when the handoff settles", async () => {
  let settle!: () => void; const ended = vi.fn();
  const drag = new NativeDragController({prepare: vi.fn(), start: vi.fn(), cancel: vi.fn(), finish: vi.fn(), importFiles: vi.fn(),
    feedback: vi.fn(), message: vi.fn(), accepted: vi.fn(), favoriteEnd: ended,
    favoriteDrop: () => new Promise<void>(resolve => { settle = resolve; })});
  const event = {id: 4, kind: "drop" as const, x: 3, y: 4, withinQuickthorn: false, sourcePane: null, shift: false, ctrl: false};
  const pending = drag.event(event, {kind: "favorite", id: "archive"});
  expect(ended).toHaveBeenCalledTimes(1);
  await drag.event({...event, id: 5, kind: "over"}, {kind: "control"}); settle(); await pending;
  expect(ended).toHaveBeenCalledTimes(1);
});
