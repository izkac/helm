import { beforeEach, expect, it, vi } from "vitest";
import type { FavoriteTarget, HotlistEntry, Query } from "../generated/api";
const read = vi.fn(), write = vi.fn();
vi.mock("../api", () => ({ query: (...args: unknown[]) => read(...args) }));
vi.mock("../coreCommandGateway", () => ({ execute: (...args: unknown[]) => write(...args) }));
const { FavoritesManagerController } = await import("./favoritesManager");
const local = (value: string): FavoriteTarget => ({ kind: "local", segments: [{ kind: "text", value }] });
const original: HotlistEntry = { id: "kept", name: "Kept", path: "/kept", target: local("kept"), alias: "my logs" };
let records: HotlistEntry[], revision: string;
beforeEach(() => {
  records = [structuredClone(original)]; revision = "r17";
  read.mockReset(); write.mockReset();
  read.mockImplementation(async (request: Query) => {
    const entries = typeof request === "object" && "Favorite" in request ? records.filter(row => row.id === request.Favorite.id) : records;
    return { Hotlist: { entries, revision, offset: 0, total: records.length, groups: [], mutations_available: true } };
  });
  write.mockImplementation(async (command: string, args: any) => {
    if (command === "folders.resolve") return { FolderDestination: {
      target: local("resolved"), path: "/resolved", source: "favorites",
      ...(args.path === "@logs/app" ? { alias: { text: args.path, alias: "logs", favorite_id: "logs", label: "Logs", rest: "app", target: local("resolved"), display: "/resolved", directory_intent: false, bare: false, store_revision: revision } } : {}),
    } };
    const record = command === "hotlist.add" ? args.record : args.mutation.record;
    records = [{ ...record, id: record.id || "added", path: "/resolved" }];
    revision = "r18";
    return { FavoriteMutation: { record_id: records[0]!.id, revision, changed: true } };
  });
});

it.each(["add", "edit", "pair-right"])("refuses a raw alias in the %s target before persistence", async mode => {
  const controller = new FavoritesManagerController(() => {}, () => {});
  await controller.initialize(mode === "add" ? undefined : original.id);
  if (mode === "add") await controller.addPath();
  if (mode === "pair-right") {
    const draft = controller.snapshot().draft!;
    controller.edit({ kind: "pair", right: { ...draft.right, path: "@logs/app" } });
  } else controller.edit({ name: "Draft", path: "@logs/app" });
  const before = structuredClone(records);
  expect(await controller.save()).toBe(false);
  expect(controller.snapshot()).toMatchObject({ dirty: true, errorField: mode === "pair-right" ? "right" : "target", feedback: null, metadata: { revision: "r17" } });
  expect(controller.snapshot().error).toMatch(/alias|aliases/i);
  expect(write.mock.calls.map(call => call[0])).toEqual(["folders.resolve"]);
  expect(records).toEqual(before);
  expect(revision).toBe("r17");
});

it("keeps typed targets and legacy aliases during unrelated edits", async () => {
  const controller = new FavoritesManagerController(() => {}, () => {});
  await controller.initialize(original.id); controller.edit({ name: "New label" });
  expect(await controller.save()).toBe(true);
  expect(write.mock.calls.map(call => call[0])).toEqual(["hotlist.edit"]);
  expect(write.mock.calls[0]![1].mutation.record).toMatchObject({ target: original.target, alias: original.alias });
});

it("accepts an explicit literal @ folder after ordinary core resolution", async () => {
  const controller = new FavoritesManagerController(() => {}, () => {});
  await controller.initialize(original.id); controller.edit({ path: "./@logs" });
  expect(await controller.save()).toBe(true);
  expect(write.mock.calls.map(call => call[0])).toEqual(["folders.resolve", "hotlist.edit"]);
  expect(write.mock.calls[1]![1].mutation.record.target).toEqual(local("resolved"));
});
