import { expect, it, vi } from "vitest";

import { QUICKTHORN_DRAG_MIME, emptyDragState } from "./dragDrop";
import { createDragDropOrchestrator } from "./dragDropOrchestrator";

it("refuses when the destination tab changes after accepted feedback", async () => {
  let state = emptyDragState();
  const transfer = vi.fn(async () => "executed" as const);
  const drag = createDragDropOrchestrator({
    state: () => state,
    setState: (next) => { state = next; },
    transfer,
    refreshWorkspace: async () => ({}) as never,
    publishFeedback: () => undefined,
    onExecuted: () => undefined,
    onError: () => undefined,
  });
  const request = (tab: number) => ({
    pane: "right" as const,
    tab,
    types: [QUICKTHORN_DRAG_MIME],
    ctrlKey: false,
    shiftKey: false,
  });

  drag.start({ pane: "left", tab: 11, index: 4, generation: 9 });
  expect(drag.over(request(22))).toEqual({ pane: "right", effect: "copy" });
  expect(await drag.drop(request(23))).toBe("refused");
  expect(transfer).not.toHaveBeenCalled();
});
