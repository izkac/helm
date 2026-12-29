import { beforeEach, expect, it, vi } from "vitest";
import type {
  FavoritePairSideRow, FavoriteTarget, FavoriteViewPreset, FolderOpenContext, HotlistEntry, HotlistWindow, Query, QueryResult,
} from "../generated/api";
import { CoreError } from "../coreError";

const read = vi.fn();
const write = vi.fn();
vi.mock("../api", () => ({ query: (...args: unknown[]) => read(...args) }));
vi.mock("../coreCommandGateway", () => ({ execute: (...args: unknown[]) => write(...args) }));
const { FavoritesManagerController, placeErrorPart } = await import("./favoritesManager");

const context: FolderOpenContext = { source: { pane: "right", tab: 19, route_generation: 7 }, other: { pane: "left", tab: 5, route_generation: 4 } };
const text = (...names: string[]): FavoriteTarget => ({ kind: "local", segments: names.map(value => ({ kind: "text" as const, value })) });
const leftView: FavoriteViewPreset = { sort: { key: "size", direction: "desc" }, filter: "*.iso", hidden: "show", landing: "newest-file" };
const rightView: FavoriteViewPreset = { hidden: "hide" };
const leftTarget = text("lib", "left");
const rightTarget: FavoriteTarget = { kind: "saved_connection", connection_id: "conn-nas", relative_path: "photos/2026" };
function sideRow(side: "left" | "right", path: string, target: FavoriteTarget, view?: FavoriteViewPreset): FavoritePairSideRow {
  return { side, path, target, availability: { kind: "ready" }, ...(view ? { view } : {}) };
}
// A pair's `target`/`path` repeat the left side for older readers: they must never be read as the pair's only target.
const pair: HotlistEntry = {
  id: "pair-a", name: "Import", kind: "pair", path: "/lib/left", target: leftTarget, group_id: "work", alias: "imp", quick_key: 3,
  pair: { left: sideRow("left", "/lib/left", leftTarget, leftView), right: sideRow("right", "nas:photos/2026", rightTarget, rightView) },
};
const presetFolder: HotlistEntry = { id: "folder-a", name: "Logs", path: "/var/log", target: text("var", "log"), view: leftView };
let records: HotlistEntry[], revision: string;
function window(entries: HotlistEntry[], offset = 0): HotlistWindow {
  return { entries, revision, offset, total: records.length, groups: [{ id: "work", name: "Work" }], mutations_available: true };
}
beforeEach(() => {
  records = [pair, presetFolder]; revision = "r1"; read.mockReset(); write.mockReset();
  read.mockImplementation(async (request: Query): Promise<QueryResult> => {
    if (typeof request === "object" && "Favorite" in request) {
      const index = records.findIndex(record => record.id === request.Favorite.id);
      return { Hotlist: window([records[index]!], index) };
    }
    if (typeof request === "object" && "Hotlist" in request) return { Hotlist: window(records.slice(request.Hotlist.offset ?? 0, (request.Hotlist.offset ?? 0) + (request.Hotlist.len ?? 50)), request.Hotlist.offset ?? 0) };
    throw new Error("unexpected query");
  });
});
const edited = () => write.mock.calls.filter(call => call[0] === "hotlist.edit").map(call => call[1].mutation.record);

it("regression: editing only a pair's label saves the full observed record, not a folder at its left side", async () => {
  const controller = new FavoritesManagerController(() => {}, () => {}, context); await controller.initialize("pair-a");
  controller.edit({ name: "Renamed" });
  write.mockResolvedValueOnce({ FavoriteMutation: { revision: "r2", record_id: "pair-a", changed: true } });
  expect(await controller.save()).toBe(true);
  expect(write).toHaveBeenCalledTimes(1); // no re-resolution of unchanged sides
  expect(write.mock.calls[0]![1].expected_revision).toBe("r1");
  expect(edited()).toEqual([{
    id: pair.id, name: "Renamed", kind: "pair", group_id: pair.group_id, alias: pair.alias, quick_key: pair.quick_key,
    left: { ...pair.pair!.left.target, view: pair.pair!.left.view },
    right: { ...pair.pair!.right.target, view: pair.pair!.right.view },
  }]);
  expect(edited()[0]).not.toHaveProperty("target");
});

it("a single folder keeps its preset when only its label changes", async () => {
  const controller = new FavoritesManagerController(() => {}, () => {}, context); await controller.initialize("folder-a");
  controller.edit({ name: "Logs 2" });
  write.mockResolvedValueOnce({ FavoriteMutation: { revision: "r2", record_id: "folder-a", changed: true } });
  await controller.save();
  expect(edited()).toEqual([{ id: "folder-a", name: "Logs 2", group_id: null, alias: null, quick_key: null, target: { ...presetFolder.target, view: leftView } }]);
});

it("edits one preset field per side without disturbing the others", async () => {
  const controller = new FavoritesManagerController(() => {}, () => {}, context); await controller.initialize("pair-a");
  controller.edit({ right: { ...controller.snapshot().draft!.right, view: { ...controller.snapshot().draft!.right.view, landing: "newest-file", sortKey: "name", sortDirection: "asc" } } });
  write.mockResolvedValueOnce({ FavoriteMutation: { revision: "r2", record_id: "pair-a", changed: true } });
  await controller.save();
  expect(edited()[0].left.view).toEqual(leftView);
  expect(edited()[0].right.view).toEqual({ ...rightView, landing: "newest-file", sort: { key: "name", direction: "asc" } });
});

it("clearing every preset field saves the side without a view", async () => {
  const controller = new FavoritesManagerController(() => {}, () => {}, context); await controller.initialize("pair-a");
  const right = controller.snapshot().draft!.right;
  controller.edit({ right: { ...right, view: { ...right.view, hidden: "" } } });
  write.mockResolvedValueOnce({ FavoriteMutation: { revision: "r2", record_id: "pair-a", changed: true } });
  await controller.save();
  expect(edited()[0].right).toEqual(rightTarget);
  expect(edited()[0].right).not.toHaveProperty("view");
});

it("Swap sides exchanges the stored targets and presets and marks the draft dirty", async () => {
  const controller = new FavoritesManagerController(() => {}, () => {}, context); await controller.initialize("pair-a");
  expect(controller.snapshot().dirty).toBe(false);
  controller.swapSides();
  expect(controller.snapshot().dirty).toBe(true);
  write.mockResolvedValueOnce({ FavoriteMutation: { revision: "r2", record_id: "pair-a", changed: true } });
  await controller.save();
  expect(edited()[0].left).toEqual({ ...rightTarget, view: rightView });
  expect(edited()[0].right).toEqual({ ...leftTarget, view: leftView });
});

it("swapping twice returns to the observed record", async () => {
  const controller = new FavoritesManagerController(() => {}, () => {}, context); await controller.initialize("pair-a");
  controller.swapSides(); controller.swapSides();
  expect(controller.snapshot().dirty).toBe(false);
});

it("adds a pair with both sides resolved, their presets and the observed store revision", async () => {
  const controller = new FavoritesManagerController(() => {}, () => {}, context); await controller.initialize();
  await controller.addPath();
  controller.edit({ kind: "pair", name: "Fresh pair" });
  const draft = controller.snapshot().draft!;
  controller.edit({ path: "/one", right: { ...draft.right, path: "/two", view: { ...draft.right.view, filter: "*.txt" } } });
  write.mockImplementation(async (command: string, args: { path?: string }) => {
    if (command === "folders.resolve") return { FolderDestination: { target: text(...args.path!.split("/").filter(Boolean)) } };
    return { FavoriteMutation: { revision: "r2", record_id: "pair-new", changed: true } };
  });
  expect(await controller.save()).toBe(true);
  const add = write.mock.calls.find(call => call[0] === "hotlist.add")!;
  expect(add[1]).toEqual({ expected_revision: "r1", record: {
    id: "", name: "Fresh pair", kind: "pair", group_id: null, alias: null, quick_key: null,
    left: text("one"), right: { ...text("two"), view: { filter: "*.txt" } },
  } });
  expect(write.mock.calls.filter(call => call[0] === "folders.resolve").map(call => call[1].path)).toEqual(["/one", "/two"]);
});

it("keeps the draft and names the side and filter after a refused preset", async () => {
  const controller = new FavoritesManagerController(() => {}, () => {}, context); await controller.initialize("pair-a");
  const right = controller.snapshot().draft!.right;
  controller.edit({ right: { ...right, view: { ...right.view, filter: "bad\nfilter" } } });
  write.mockRejectedValueOnce(new CoreError({ kind: { FavoriteValidation: { field: "right" } }, target: "right", reason: "A preset filter cannot contain control characters", action: null }));
  expect(await controller.save()).toBe(false);
  expect(controller.snapshot()).toMatchObject({ dirty: true, errorField: "right", feedback: null,
    draft: { kind: "pair", right: { view: { filter: "bad\nfilter" } } } });
  expect(controller.snapshot().error).toContain("preset filter");
});

it.each(["left", "right"] as const)("an unresolvable %s path routes the typed error to that side and keeps the draft", async side => {
  const controller = new FavoritesManagerController(() => {}, () => {}, context); await controller.initialize("pair-a");
  const draft = controller.snapshot().draft!;
  if (side === "left") controller.edit({ path: "nonsense" });
  else controller.edit({ right: { ...draft.right, targetKind: "path", path: "nonsense" } }); // the fixture's right side is a saved connection
  write.mockImplementation(async (command: string) => {
    if (command === "folders.resolve") throw new CoreError({ kind: { FavoriteValidation: { field: "path" } }, target: "path", reason: "Enter a full or explicit relative path", action: null });
    throw new Error("the record must not be sent after a failed resolution");
  });
  expect(await controller.save()).toBe(false);
  expect(controller.snapshot()).toMatchObject({ dirty: true, errorField: side, feedback: null, error: "Enter a full or explicit relative path" });
  expect(write.mock.calls.map(call => call[0])).toEqual(["folders.resolve"]);
  expect(placeErrorPart(controller.snapshot().draft!, controller.snapshot().errorField, controller.snapshot().error)).toEqual({ side: side === "left" ? "primary" : "right", part: "target" });
});

it("a single folder keeps the resolver's own field for an unresolvable path", async () => {
  const controller = new FavoritesManagerController(() => {}, () => {}, context); await controller.initialize("folder-a");
  controller.edit({ path: "nonsense" });
  write.mockRejectedValueOnce(new CoreError({ kind: { FavoriteValidation: { field: "path" } }, target: "path", reason: "Enter a full path", action: null }));
  await controller.save();
  expect(controller.snapshot().errorField).toBe("path");
});
