import {beforeEach, expect, it, vi} from "vitest";
import type {TauriPage} from "@srsholmes/tauri-playwright";
import * as drag from "./drag.ts";
import {nativeDragInput} from "./nativeInput.ts";

vi.mock("./nativeInput.ts", () => ({nativeDragInput: vi.fn(async () => ({requestedMs: 600, elapsedMs: 601}))}));
beforeEach(() => vi.clearAllMocks());

it("holds at A, resolves B after opening, drops at B and releases on failure", async () => {
  const evaluate = vi.fn().mockResolvedValueOnce(JSON.stringify({source:[1,2], target:[3,4], scale:1}))
    .mockResolvedValueOnce(JSON.stringify({target:[8,9],scale:1}));
  const page = {evaluate} as unknown as TauriPage;
  expect(drag.dwellInAppDrag, "stationary native dwell is required").toBeTypeOf("function");
  expect(drag.moveInAppDragTo, "new menu geometry must be resolved while held").toBeTypeOf("function");
  await drag.beginInAppDrag(page,"source","control",{shiftKey:true});
  expect(await drag.dwellInAppDrag(page,600)).toEqual({requestedMs:600,elapsedMs:601});
  await drag.moveInAppDragTo(page,"entry");
  await drag.dropInAppDrag(page);
  expect(vi.mocked(nativeDragInput).mock.calls.map(([input]) => input)).toEqual([
    {phase:"begin",source:[1,2],target:[3,4],scale:1,shiftKey:true},
    {phase:"dwell",durationMs:600},
    {phase:"waypoint",target:[8,9],scale:1,shiftKey:true},
    {phase:"drop",target:[8,9],scale:1,shiftKey:true},
  ]);
  evaluate.mockResolvedValueOnce(JSON.stringify({source:[1,2],target:[3,4],scale:1})).mockRejectedValueOnce(Error("gone"));
  await drag.beginInAppDrag(page,"source","control",{shiftKey:true});
  await expect(drag.moveInAppDragTo(page,"gone")).rejects.toThrow("gone");
  expect(vi.mocked(nativeDragInput).mock.calls.at(-1)?.[0]).toEqual({phase:"end"});
  await expect(drag.dropInAppDrag(page)).rejects.toThrow("No native drag");
});
