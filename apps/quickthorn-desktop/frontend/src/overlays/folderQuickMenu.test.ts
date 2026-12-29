import { beforeEach, expect, it, vi } from "vitest";
import type { FolderOpenContext, FolderQuickMenu, FolderQuickMenuRow } from "../generated/api";
const queryMock = vi.fn(), executeMock = vi.fn();
vi.mock("../api", () => ({ query: (...args: unknown[]) => queryMock(...args) }));
vi.mock("../coreCommandGateway", () => ({ execute: (...args: unknown[]) => executeMock(...args), coreCommands: { capture: (read: () => unknown) => read() } }));
import * as hotlist from "./hotlist";

const context: FolderOpenContext = { source: { pane: "right", tab: 27, route_generation: 4 }, other: { pane: "left", tab: 3, route_generation: 12 } };
const row: FolderQuickMenuRow = { id: "winner-u", favorite_id: "winner-u", name: "Ungrouped winner", path: "/same", target: { kind: "local", segments: [{ kind: "text", value: "same" }] }, source: "favorites", quick_key: 2, bindings: ["Meta+H"], availability: { kind: "ready" } };
const recent: FolderQuickMenuRow = { ...row, id: "recent", favorite_id: null, source: "recent", quick_key: null, bindings: [], name: "Recent exact target" };
const model: FolderQuickMenu = { store_revision: "observational-only", store: { kind: "loaded" }, bindings: { open: "Enter", new_tab: "Ctrl+N", other: "Ctrl+O", quick_key_modifier: "Ctrl" }, favorites_total: 13, favorites_shown: 1, favorites_omitted: 12, sections: [{ kind: "ungrouped", rows: [row] }, { kind: "recent", rows: [recent] }], quick_keys: [{ slot: 3, id: "hidden-x12", name: "Hidden" }, { slot: 1, id: "discarded-g", name: "Noncanonical" }] };
beforeEach(() => {
  queryMock.mockReset(); executeMock.mockReset();
  queryMock.mockImplementation(async request => "FolderQuickMenu" in request ? { FolderQuickMenu: model } : { FolderFavoriteDraft: { source: context.source, name: "same", target: row.target } });
  executeMock.mockResolvedValue({ FolderOpen: { intent: "open", status: "opened", tab: 27 } });
});
async function controller() {
  const controller = new hotlist.FolderQuickMenuController(context, () => {});
  await controller.load(); return controller;
}
it("loads one bounded frozen core view and compares the typed current target", async () => {
  const menu = await controller();
  expect(menu.snapshot().model).toEqual(model);
  expect(queryMock.mock.calls.filter(call => "FolderQuickMenu" in call[0])).toEqual([[{ FolderQuickMenu: { context } }]]);
  expect(menu.isCurrent(row)).toBe(true);
  expect(menu.isCurrent({ ...row, target: { kind: "local", segments: [{ kind: "text", value: "Same" }] } })).toBe(false);
});
it("opens the grouped winner and full slot map by current ID with the original capture", async () => {
  const menu = await controller();
  await menu.activate(row, "other");
  expect(executeMock).toHaveBeenLastCalledWith("hotlist.go", { id: "winner-u", context, mode: "other" });
  await menu.activateSlot(3);
  expect(executeMock).toHaveBeenLastCalledWith("hotlist.go", { id: "hidden-x12", context, mode: "current" });
  await menu.activateSlot(1);
  expect(executeMock).toHaveBeenLastCalledWith("hotlist.go", { id: "discarded-g", context, mode: "current" });
  expect(queryMock.mock.calls.filter(call => "FolderQuickMenu" in call[0])).toHaveLength(1);
});
it("opens a Recent by its observed typed target with a fresh intent", async () => {
  const menu = await controller(); await menu.activate(recent, "new_tab");
  expect(executeMock).toHaveBeenLastCalledWith("folders.open", expect.objectContaining({
    context, mode: "new_tab", intent: expect.stringContaining("quick-menu-"),
    destination: { target: recent.target, source: "recent" },
  }));
});
it("keeps the frozen menu and typed stale-ID failure inline", async () => {
  const menu = await controller();
  executeMock.mockResolvedValueOnce({ FolderOpen: { intent: "stale", status: "failed", error: { kind: "FavoriteNotFound", reason: "Removed favorite", target: row.id, action: "Open Favorites" } } });
  expect(await menu.activate(row)).toBeNull();
  expect(menu.snapshot().error).toContain("Removed favorite");
  expect(menu.snapshot().refusal?.kind).toBe("FavoriteNotFound");
  expect(menu.snapshot().model).toBe(model);
});
