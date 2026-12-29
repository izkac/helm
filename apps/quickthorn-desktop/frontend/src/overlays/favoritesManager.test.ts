import { beforeEach, expect, it, vi } from "vitest";
import type { FolderOpenContext, HotlistEntry, HotlistWindow, Query, QueryResult } from "../generated/api";
import { CoreError } from "../coreError";
const read = vi.fn();
const write = vi.fn();
vi.mock("../api", () => ({ query: (...args: unknown[]) => read(...args) }));
vi.mock("../coreCommandGateway", () => ({ execute: (...args: unknown[]) => write(...args) }));
const { FavoritesManagerController, groupMove } = await import("./favoritesManager");
const context: FolderOpenContext = { source: { pane: "right", tab: 19, route_generation: 7 }, other: { pane: "left", tab: 5, route_generation: 4 } };
const a: HotlistEntry = { id: "a", name: "src", path: "/client-a/src", target: { kind: "local", segments: [{ kind: "native", encoding: "windows-utf16le", hex: "00d8" }] }, alias: "dev", quick_key: 2 };
const b: HotlistEntry = { id: "b", name: "src", path: "/client-b/src", target: { kind: "local", segments: [{ kind: "text", value: "client-b" }, { kind: "text", value: "src" }] } };
let records: HotlistEntry[], revision: string;
function window(entries: HotlistEntry[], offset = 0): HotlistWindow {
  return { entries, revision, offset, total: records.length, groups: [{ id: "work", name: "Work" }], mutations_available: true };
}
beforeEach(() => {
  records = [a, b]; revision = "r1"; read.mockReset(); write.mockReset();
  read.mockImplementation(async (request: Query): Promise<QueryResult> => {
    if (typeof request === "object" && "Favorite" in request) {
      const index = records.findIndex(record => record.id === request.Favorite.id);
      if (index < 0) throw new Error("favorite removed");
      return { Hotlist: window([records[index]!], index) };
    }
    if (typeof request === "object" && "Hotlist" in request) {
      const offset = request.Hotlist.offset ?? 0, len = request.Hotlist.len ?? 50;
      return { Hotlist: window(records.slice(offset, offset + len), offset) };
    }
    throw new Error("unexpected query");
  });
});

it("loads only a bounded search page and one stable-ID editor record", async () => {
  const controller = new FavoritesManagerController(() => {}, () => {}, context);
  await controller.initialize("b");
  expect(read.mock.calls.map(call => call[0])).toEqual([{ Hotlist: { filter: "", len: 50, offset: 0, expected_revision: undefined } }, { Favorite: { id: "b" } }]);
  expect(controller.snapshot().draft?.path).toBe("/client-b/src");
});
it("protects a dirty duplicate-label draft before selection and close", async () => {
  const close = vi.fn(), controller = new FavoritesManagerController(() => {}, close, context);
  await controller.initialize("a"); controller.edit({ name: "Retained draft" }); await controller.select("b");
  expect(controller.snapshot()).toMatchObject({ pending: { kind: "select", id: "b" }, dirty: true, draft: { id: "a", name: "Retained draft" } });
  controller.keepEditing(); controller.requestClose(); expect(close).not.toHaveBeenCalled();
  expect(controller.snapshot().pending).toEqual({ kind: "close" });
  await controller.discard(); expect(close).toHaveBeenCalledTimes(1); expect(write).not.toHaveBeenCalled();
});
it("retains the draft and identifies the alias field after a refused save", async () => {
  const controller = new FavoritesManagerController(() => {}, () => {}, context); await controller.initialize("a");
  controller.edit({ alias: "conflicting" });
  write.mockRejectedValueOnce(new CoreError({ kind: { FavoriteValidation: { field: "alias" } }, reason: "Alias is already used", target: "alias", action: "Choose another alias" }));
  expect(await controller.save()).toBe(false);
  expect(controller.snapshot()).toMatchObject({ dirty: true, draft: { alias: "conflicting" }, original: { alias: "dev" }, errorField: "alias", feedback: null });
});
it("edits metadata without reparsing an unchanged lossless native target", async () => {
  const controller = new FavoritesManagerController(() => {}, () => {}, context); await controller.initialize("a"); controller.edit({ name: "New label" });
  write.mockImplementationOnce(async () => {
    records = [{ ...a, name: "New label" }, b]; revision = "r2";
    return { FavoriteMutation: { revision, record_id: "a", changed: true, undo_token: "undo" } };
  });
  expect(await controller.save()).toBe(true);
  expect(write.mock.calls).toHaveLength(1);
  expect(write.mock.calls[0]).toEqual(["hotlist.edit", { expected_revision: "r1", mutation: { kind: "edit", record: { id: "a", name: "New label", target: a.target, alias: "dev", group_id: null, quick_key: 2 } } }]);
  expect(controller.snapshot()).toMatchObject({ dirty: false, original: { name: "New label" } });
});
it("keeps an external-conflict draft during explicit reload and uses the reviewed revision on retry", async () => {
  const controller = new FavoritesManagerController(() => {}, () => {}, context); await controller.initialize("a"); controller.edit({ name: "Mine" });
  write.mockRejectedValueOnce(new CoreError({ kind: "FavoriteConflict", reason: "Store changed", action: "Reload Favorites", target: null }));
  expect(await controller.save()).toBe(false);
  records = [{ ...a, name: "External edit" }, b]; revision = "r8";
  write.mockResolvedValueOnce(null); await controller.reloadKeepingDraft();
  expect(controller.snapshot()).toMatchObject({ original: { name: "External edit" }, draft: { name: "Mine" }, dirty: true });
  write.mockResolvedValueOnce({ FavoriteMutation: { revision: "r9", record_id: "a", changed: true } });
  await controller.save();
  expect(write.mock.calls.at(-1)?.[1].expected_revision).toBe("r8");
});
it("does not overwrite an unreadable store through a new empty editor", async () => {
  read.mockResolvedValue({ Hotlist: { ...window([]), mutations_available: false, diagnostic: "Invalid TOML" } });
  const controller = new FavoritesManagerController(() => {}, () => {}, context); await controller.initialize();
  controller.edit({ name: "New", path: "/new" }); expect(await controller.save()).toBe(false);
  expect(write).not.toHaveBeenCalled(); expect(controller.snapshot().metadata?.diagnostic).toBe("Invalid TOML");
});
it("keeps the original revision and dirty draft after automatic external invalidation", async () => {
  const controller = new FavoritesManagerController(() => {}, () => {}, context);
  await controller.initialize("a"); controller.edit({ name: "Mine" });
  records = [{ ...a, name: "External edit" }, b]; revision = "r8";
  await controller.invalidate();
  expect(controller.snapshot()).toMatchObject({ original: { name: "src" }, draft: { name: "Mine" }, dirty: true, metadata: { revision: "r1" } });
  expect(controller.snapshot().error).toContain("changed outside");
  write.mockRejectedValueOnce(new CoreError({ kind: "FavoriteConflict", reason: "Store changed", action: "Reload Favorites", target: null }));
  expect(await controller.save()).toBe(false);
  expect(write.mock.calls.at(-1)?.[1].expected_revision).toBe("r1");
});
it("moves one stable ID relative to the actual store order beyond the current search page", async () => {
  records = [a, b, { ...b, id: "c", path: "/third/src" }];
  const controller = new FavoritesManagerController(() => {}, () => {}, context); await controller.initialize("a");
  write.mockResolvedValueOnce({ FavoriteMutation: { revision: "r2", record_id: "a", changed: true } });
  await controller.move(1);
  expect(read).toHaveBeenCalledWith({ Hotlist: { offset: 2, len: 1, expected_revision: "r1" } });
  expect(write).toHaveBeenCalledWith("hotlist.reorder", { expected_revision: "r1", mutation: { kind: "reorder", id: "a", before: "c" } });
});
it("keeps group IDs while moving and refuses edge moves", () => {
  const groups = [{ id: "a", name: "A" }, { id: "b", name: "B" }, { id: "c", name: "C" }];
  expect(groupMove(groups, "a", -1)).toBeNull();
  expect(groupMove(groups, "a", 1)).toEqual({ kind: "reorder_group", id: "a", before: "c" });
  expect(groupMove(groups, "c", -1)).toEqual({ kind: "reorder_group", id: "c", before: "b" });
});
it("rejects a group draft's observed revision after the clean favorite editor reloads", async () => {
  const controller = new FavoritesManagerController(() => {}, () => {}, context);
  await controller.initialize("a");
  const observedRevision = controller.snapshot().metadata!.revision;
  const mutation = { kind: "save_group" as const, group: { id: "work", name: "My group draft" } };
  records = [{ ...a, name: "External favorite edit" }, b]; revision = "external-group-revision";
  await controller.invalidate();
  expect(controller.snapshot()).toMatchObject({ dirty: false, original: { name: "External favorite edit" }, metadata: { revision } });
  const conflict = new CoreError({ kind: "FavoriteConflict", reason: "Store changed", action: "Reload Favorites", target: null });
  write.mockImplementationOnce(async (_command, args) => {
    if (args.expected_revision !== revision) throw conflict;
    return { FavoriteMutation: { revision, changed: true } };
  });
  expect(await controller.group(mutation, observedRevision)).toBe(false);
  expect(write).toHaveBeenCalledWith("hotlist.group_save", { expected_revision: observedRevision, mutation });
  expect(controller.snapshot()).toMatchObject({ error: conflict.message, feedback: null });
});
