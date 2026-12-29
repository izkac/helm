import { expect, it, vi } from "vitest";
import { shouldSuppressChords, type OverlayChordState } from "./suppress";
import { shellOverlayForCommand } from "./routing";
import { routeShellCommand } from "../shellCommandRoute";
const queryMock = vi.fn(), executeMock = vi.fn();
vi.mock("../api", () => ({ query: (...args: unknown[]) => queryMock(...args) }));
vi.mock("../coreCommandGateway", () => ({ execute: (...args: unknown[]) => executeMock(...args) }));
import { ChordResolver } from "../keys/resolver";
it("suppresses workspace chords when only the quick menu owns focus", () => {
  expect(shouldSuppressChords({ favoritesQuickMenuOpen: true } as OverlayChordState)).toBe(true);
});
it("routes the palette command to a quick-menu presentation without headless execution or second capture", async () => {
  expect(shellOverlayForCommand("hotlist.quick_menu")).toBe("favorites-quick-menu");
  const execute = vi.fn(), onExecuted = vi.fn();
  await routeShellCommand("hotlist.quick_menu", { execute, onExecuted, activeTab: () => 1, confirmDelete: { mark: vi.fn(), request: vi.fn() }, onNeedsName: vi.fn(), onNeedsRename: vi.fn(), onNeedsHotlist: vi.fn(), onFailed: vi.fn() });
  expect(execute).not.toHaveBeenCalled(); expect(onExecuted).toHaveBeenCalledWith("hotlist.quick_menu");
});
it("intercepts only a valid null quick-menu binding while preserving malformed args for typed refusal", async () => {
  queryMock.mockResolvedValueOnce({ ChordResolution: { Command: { id: "hotlist.quick_menu", args: null } } });
  expect(await new ChordResolver().feed({ key: "q", ctrlKey: true, altKey: false, shiftKey: false })).toEqual({ kind: "executed", id: "hotlist.quick_menu" });
  expect(executeMock).not.toHaveBeenCalled();
  queryMock.mockResolvedValueOnce({ ChordResolution: { Command: { id: "hotlist.quick_menu", args: {} } } });
  executeMock.mockRejectedValueOnce(new Error("InvalidArguments"));
  expect(await new ChordResolver().feed({ key: "q", ctrlKey: true, altKey: false, shiftKey: false })).toEqual({ kind: "failed", message: "InvalidArguments" });
  expect(executeMock).toHaveBeenLastCalledWith("hotlist.quick_menu", {}, "Ctrl+Q");
});
