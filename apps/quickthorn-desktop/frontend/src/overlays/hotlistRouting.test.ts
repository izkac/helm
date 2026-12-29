import { expect, it, vi } from "vitest";
const queryMock = vi.fn(), executeMock = vi.fn();
vi.mock("../api", () => ({ query: (...args: unknown[]) => queryMock(...args) }));
vi.mock("../coreCommandGateway", () => ({ execute: (...args: unknown[]) => executeMock(...args) }));
import { requiresHotlistPicker } from "./hotlist";
import { ChordResolver } from "../keys/resolver";

const context = { source: { pane: "left", tab: 2, route_generation: 3 }, other: { pane: "right", tab: 4, route_generation: 5 } };
it("validates the whole raw schema before classifying an omitted target", () => {
  for (const args of [null, {}, { id: null, name: null, context, mode: "other" }])
    expect(requiresHotlistPicker("hotlist.go", args)).toBe(true);
  for (const args of [{ id: "fav" }, { name: "Work" }, [], "bad", 7, { id: 3 }, { name: false },
    { extra: true }, { mode: "bogus" }, { context: { source: context.source } },
    { context: { ...context, extra: true } }, { context: { ...context, source: { ...context.source, tab: -1 } } },
    { context: { ...context, source: { ...context.source, route_generation: 1e100 } } }])
    expect(requiresHotlistPicker("hotlist.go", args)).toBe(false);
});
it("rejects invalid pane discriminants through the generated oneOf schema", () => {
  expect(requiresHotlistPicker("hotlist.go", { context: { ...context, source: { ...context.source, pane: "middle" } } })).toBe(false);
});
it("preserves malformed raw bindings for typed core refusal instead of opening a picker", async () => {
  for (const args of [[], "bad", 7, { extra: true }, { mode: "bogus" }, { context: {} }]) {
    queryMock.mockResolvedValueOnce({ ChordResolution: { Command: { id: "hotlist.go", args } } });
    executeMock.mockRejectedValueOnce(new Error("InvalidArguments"));
    const result = await new ChordResolver().feed({ key: "d", ctrlKey: true, altKey: false, shiftKey: false });
    expect(result).toEqual({ kind: "failed", message: "InvalidArguments" });
    expect(executeMock).toHaveBeenLastCalledWith("hotlist.go", args, "Ctrl+D");
  }
});
it("retains a valid supplied picker capture and destination mode", async () => {
  const args = { context, mode: "other" };
  queryMock.mockResolvedValueOnce({ ChordResolution: { Command: { id: "hotlist.go", args } } });
  expect(await new ChordResolver().feed({ key: "d", ctrlKey: true, altKey: false, shiftKey: false }))
    .toEqual({ kind: "needsHotlist", args });
});
