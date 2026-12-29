import { expect, it, vi } from "vitest";
import type { HotlistEntry, Query } from "../generated/api";
const boundary = vi.hoisted(() => ({ query: vi.fn(), execute: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandGateway", () => ({ execute: boundary.execute }));
const { FavoritesManagerController } = await import("./favoritesManager");

it("6.1 observation updates retain the draft, saved metadata revision and external conflict, even off the search page", async () => {
  let entry: HotlistEntry = { id: "saved", name: "Original", path: "/folder", target: { kind: "local", segments: [] }, health: null, identity: { status: "not_yet_recorded" } };
  let revision = "r1", hidden = false;
  boundary.query.mockImplementation(async (q: Query) => ({ Hotlist: { entries: hidden && typeof q === "object" && "Hotlist" in q ? [] : [entry], groups: [], total: 1, revision, offset: 0, mutations_available: true } }));
  const manager = new FavoritesManagerController(() => {}, () => {});
  await manager.initialize(entry.id); manager.edit({ name: "Unsaved" });
  hidden = true; revision = "external-r2"; entry = { ...entry, name: "External", health: { last_outcome: "success", last_success: "2026-11-14" }, identity: { status: "recorded" } };
  await manager.invalidate();
  const conflict = manager.snapshot().error;
  expect(conflict).toContain("changed outside this editor");
  expect(manager.snapshot()).toMatchObject({ dirty: true, draft: { name: "Unsaved" }, original: { name: "Original", identity: { status: "recorded" } }, metadata: { revision: "r1" } });
  entry = { ...entry, health: { last_outcome: "failure", last_failure: "2026-11-14", last_failure_cause: "access_denied" } };
  await manager.invalidate();
  expect(manager.snapshot().error).toBe(conflict);
  expect(manager.snapshot().original?.health?.last_outcome).toBe("failure");
  boundary.execute.mockRejectedValue(new Error("revision conflict"));
  await manager.save();
  expect(boundary.execute.mock.calls[0]?.[1]).toMatchObject({ expected_revision: "r1", mutation: { record: { name: "Unsaved" } } });
  expect(boundary.execute.mock.calls[0]?.[1].mutation.record).not.toHaveProperty("health");
  expect(boundary.execute.mock.calls[0]?.[1].mutation.record).not.toHaveProperty("identity");
  manager.dispose();
});

it("6.1 a pair's metadata-only preset edit does not hide new recorded health from its unsaved editor", async () => {
  const target = { kind: "local" as const, segments: [] };
  let entry: HotlistEntry = { id: "pair", name: "Pair", kind: "pair", path: "/left", target,
    pair: { left: { side: "left", path: "/left", target, availability: { kind: "ready" } }, right: { side: "right", path: "/right", target, availability: { kind: "ready" } } },
    identity: { status: "not_applicable" } };
  let revision = "r1";
  boundary.query.mockImplementation(async () => ({ Hotlist: { entries: [entry], groups: [], total: 1, revision, offset: 0, mutations_available: true } }));
  const manager = new FavoritesManagerController(() => {}, () => {});
  await manager.initialize(entry.id); manager.edit({ name: "Unsaved pair" });
  revision = "preset-r2";
  entry = { ...entry, pair: { ...entry.pair!, left: { ...entry.pair!.left, view: { hidden: "show" } } }, health: { last_outcome: "success", last_success: "2026-11-14" } };
  await manager.invalidate();
  expect(manager.snapshot().original?.health?.last_success).toBe("2026-11-14");
  expect(manager.snapshot().original?.pair?.left.view).toBeUndefined();
  expect(manager.snapshot().draft?.name).toBe("Unsaved pair");
  expect(manager.snapshot().metadata?.revision).toBe("r1");
  expect(manager.snapshot().error).toContain("changed outside this editor");
  manager.dispose();
});

it("6.1 a delayed observation cannot rewind an editor reloaded while its read was pending", async () => {
  let entry: HotlistEntry = { id: "saved", name: "Old", path: "/folder", target: { kind: "local", segments: [] } };
  let revision = "r1", hidden = false, delay = false;
  const page = () => ({ Hotlist: { entries: [entry], groups: [], total: 1, revision, offset: 0, mutations_available: true } });
  let complete!: (value: ReturnType<typeof page>) => void;
  boundary.query.mockImplementation(async (q: any) => {
    if (q.Favorite && delay) { delay = false; return new Promise(resolve => { complete = resolve; }); }
    const result = page();
    return q.Hotlist && hidden ? { Hotlist: { ...result.Hotlist, entries: [] } } : result;
  });
  const manager = new FavoritesManagerController(() => {}, () => {});
  await manager.initialize(entry.id); manager.edit({ name: "Draft" });
  const old = page(); hidden = true; delay = true;
  const pending = manager.invalidate();
  for (let i = 0; i < 10; i++) await Promise.resolve();
  entry = { ...entry, name: "Reloaded", health: { last_outcome: "success", last_success: "2026-11-14" } }; revision = "r2";
  await manager.load(entry.id);
  complete(old); await pending;
  expect(manager.snapshot()).toMatchObject({ dirty: false, draft: { name: "Reloaded" }, original: { name: "Reloaded", health: { last_success: "2026-11-14" } }, metadata: { revision: "r2" }, error: null });
  manager.dispose();
});

it("6.1 a failed bounded observation read retains the draft and reports the failure", async () => {
  const entry: HotlistEntry = { id: "saved", name: "Saved", path: "/folder", target: { kind: "local", segments: [] } };
  let hidden = false;
  boundary.query.mockImplementation(async (q: any) => {
    if (hidden && q.Favorite) throw new Error("Observation unavailable");
    return { Hotlist: { entries: hidden ? [] : [entry], groups: [], total: 1, revision: "r1", offset: 0, mutations_available: true } };
  });
  const manager = new FavoritesManagerController(() => {}, () => {});
  await manager.initialize(entry.id); manager.edit({ name: "Draft" }); hidden = true;
  await expect(manager.invalidate()).resolves.toBeUndefined();
  expect(manager.snapshot()).toMatchObject({ dirty: true, draft: { name: "Draft" }, metadata: { revision: "r1" }, error: "Observation unavailable" });
  manager.dispose();
});
