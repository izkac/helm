import { expect, it, vi } from "vitest";
import type { HotlistEntry, Query } from "../generated/api";
const boundary = vi.hoisted(() => ({ read: vi.fn(), write: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.read }));
vi.mock("../coreCommandGateway", () => ({ execute: boundary.write }));
const { FavoritesManagerController } = await import("./favoritesManager");
it("5.5 retains a draft and the accepted record when its own publication invalidates a busy save", async () => {
  let row: HotlistEntry = { id: "stable", name: "Before", path: "/folder", target: { kind: "local", segments: [] } };
  let revision = "before";
  boundary.read.mockImplementation(async (q: Query) => ({ Hotlist: {
    entries: typeof q === "object" && "Hotlist" in q && q.Hotlist.len === 0 ? [] : [row], groups: [],
    revision, total: 1, offset: 0, mutations_available: true,
  } }));
  const controller = new FavoritesManagerController(() => {}, () => {});
  await controller.initialize("stable"); controller.edit({ name: "Accepted own save" });
  let finish!: (value: unknown) => void;
  boundary.write.mockImplementation(() => new Promise(resolve => { finish = resolve; }));
  const saving = controller.save();
  for (let i = 0; i < 10; i++) await Promise.resolve();
  row = { ...row, name: "Accepted own save" }; revision = "accepted";
  const reads = boundary.read.mock.calls.length;
  await controller.invalidate();
  expect(boundary.read.mock.calls.length).toBe(reads);
  expect(controller.snapshot()).toMatchObject({ busy: true, draft: { id: "stable", name: "Accepted own save" }, dirty: true, error: null });
  finish({ FavoriteMutation: { changed: true, revision, record_id: "stable", undo_token: "undo" } });
  expect(await saving).toBe(true);
  expect(controller.snapshot()).toMatchObject({ busy: false, draft: { id: "stable", name: "Accepted own save" }, original: { id: "stable", name: "Accepted own save" }, dirty: false, error: null, feedback: { revision: "accepted" } });
});
