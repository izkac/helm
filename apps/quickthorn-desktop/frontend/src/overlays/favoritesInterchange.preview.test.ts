import { beforeEach, expect, it, vi } from "vitest";
import { CoreError } from "../coreError";
import type { FavoritesImportCandidate, FavoritesImportPreviewWindow, Query } from "../generated/api";
const boundary = vi.hoisted(() => ({ query: vi.fn(), execute: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandGateway", () => ({ execute: boundary.execute, coreCommands: { capture: (read: () => unknown) => read() } }));
const { FavoritesManagerController } = await import("./favoritesManager");
let rows: FavoritesImportCandidate[], revision: string, id: string;
const candidate = (id: string, selected = true): FavoritesImportCandidate => ({ id, label: id, group: "Work / Sources", status: "new", selected, selectable: true, notes: [], place: { kind: "folder", target: { kind: "local", segments: [{ kind: "text", value: id }] } } });
function page(offset = 0, len = 50, status?: string | null): FavoritesImportPreviewWindow {
  const filtered = rows.filter(r => !status || r.status === status);
  return { preview: id, source: "total_commander", state: "ready", options: {}, candidates: filtered.slice(offset, offset + len), total: filtered.length, offset, counts: Object.fromEntries([...new Set(rows.map(r => r.status))].map(s => [s, rows.filter(r => r.status === s).length])), note_counts: {}, reports: [], store_revision: revision, limits_exceeded: false };
}
beforeEach(() => {
  rows = Array.from({ length: 53 }, (_, i) => candidate("c" + i)); revision = "r1"; id = "p1";
  boundary.query.mockReset(); boundary.execute.mockReset();
  boundary.query.mockImplementation(async (q: Query) => {
    if (typeof q === "object" && "FavoritesImportPreview" in q) return { FavoritesImportPreview: page(q.FavoritesImportPreview.offset, q.FavoritesImportPreview.len, q.FavoritesImportPreview.status) };
    return { Hotlist: { revision, entries: [], total: 0, offset: 0, groups: [], mutations_available: true } };
  });
  boundary.execute.mockImplementation(async (command: string) => command === "hotlist.import.preview" ? { FavoritesImportStarted: { preview: id, state: "pending" } } : command === "hotlist.import.apply" ? { FavoritesImportApplied: { preview: id, revision: "r2", favorite_ids: ["saved-a", "saved-b"], group_ids: ["work"], undo_token: "whole-import" } } : command === "hotlist.undo" ? { FavoriteMutation: { revision: "r3", changed: true } } : null);
});
it("keeps only one bounded page, preserves deselections across pages and imports their exact selected IDs", async () => {
  const manager = new FavoritesManagerController(() => {}, () => {}), c = manager.interchange("import", () => {});
  await c.preview(); c.select("c1", false); await c.page(50); expect(c.snapshot().page?.candidates.map(r => r.id)).toEqual(rows.slice(50).map(r => r.id));
  c.select("c51", false); await c.page(0); expect(c.selected(rows[1]!)).toBe(false); await c.apply();
  expect(boundary.execute).toHaveBeenCalledWith("hotlist.import.apply", { preview: "p1", expected_revision: "r1", select: rows.filter(r => r.id !== "c1" && r.id !== "c51").map(r => r.id) });
  expect(boundary.query.mock.calls.filter(([q]) => q.FavoritesImportPreview).every(([q]) => q.FavoritesImportPreview.len === 50)).toBe(true);
  expect(c.snapshot().imported?.favorite_ids).toEqual(["saved-a", "saved-b"]);
  expect(manager.snapshot().feedbackNotice).toContain("Imported 2 favorites"); await c.undo();
  expect(boundary.execute).toHaveBeenCalledWith("hotlist.undo", { expected_revision: "r2", mutation: { kind: "undo", token: "whole-import" } }); expect(manager.snapshot().feedback).toBeNull(); c.dispose();
});
it("recomputes a revision conflict, retains checked and explicitly unchecked choices, drops invalid ones, and requires reconfirmation", async () => {
  rows = [candidate("a", false), candidate("b"), candidate("c")];
  const c = new FavoritesManagerController(() => {}, () => {}).interchange("import", () => {}); await c.preview(); c.select("a", true); c.select("b", false);
  const normal = boundary.execute.getMockImplementation()!;
  boundary.execute.mockImplementation(async (command, args) => {
    if (command === "hotlist.import.apply" && revision === "r1") { revision = "external"; id = "p2"; rows = [candidate("a", false), candidate("b"), { ...candidate("c"), status: "already_saved", selectable: false }]; throw new CoreError({ kind: { FavoritesInterchange: { error: { kind: "revision_conflict", expected: "r1", current: revision } } }, reason: "safe", target: null, action: null }); }
    return normal(command, args);
  });
  await c.apply(); expect(boundary.execute.mock.calls.filter(([id]) => id === "hotlist.import.apply")).toHaveLength(1);
  expect(c.snapshot().error).toContain("confirm Import again"); expect(c.selected(rows[0]!)).toBe(true); expect(c.selected(rows[1]!)).toBe(false); expect(c.selected(rows[2]!)).toBe(false);
  await c.apply(); expect(boundary.execute).toHaveBeenLastCalledWith("hotlist.import.apply", { preview: "p2", expected_revision: "external", select: ["a"] }); c.dispose();
});
it("leaves Explorer defaults unchecked and refuses checks for nonselectable rows", async () => {
  rows = [candidate("a", false), { ...candidate("blocked"), selectable: false, status: "ambiguous_connection", matching_connection_count: 9000 }];
  const c = new FavoritesManagerController(() => {}, () => {}).interchange("import", () => {}); await c.preview(); expect(c.selected(rows[0]!)).toBe(false); c.select("blocked", true); expect(c.selected(rows[1]!)).toBe(false);
  c.select("a", true); await c.apply(); expect(boundary.execute).toHaveBeenCalledWith("hotlist.import.apply", { preview: "p1", expected_revision: "r1", select: ["a"] }); c.dispose();
});
it("retains inputs and choices on apply failure, and ignores a pending page after disposal", async () => {
  const publish = vi.fn(), c = new FavoritesManagerController(() => {}, () => {}).interchange("import", publish); c.path("retained.ini"); await c.preview(); c.select("c0", false);
  boundary.execute.mockRejectedValueOnce(new Error("transport details must not appear")); await c.apply(); expect(c.snapshot().path).toBe("retained.ini"); expect(c.selected(rows[0]!)).toBe(false); expect(c.snapshot().error).not.toContain("transport details");
  let finish!: (value: unknown) => void; boundary.query.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; })); const pending = c.page(50); c.dispose(); const count = publish.mock.calls.length; finish({ FavoritesImportPreview: page(50) }); await pending; expect(publish).toHaveBeenCalledTimes(count);
});
it("keeps a committed late apply's Undo in the living manager without reviving the closed wizard or replacing a new draft", async () => {
  rows = [candidate("a")];
  const manager = new FavoritesManagerController(() => {}, () => {}); await manager.initialize();
  const publish = vi.fn(), c = manager.interchange("import", publish); await c.preview();
  let finish!: (value: unknown) => void, signal!: () => void;
  const started = new Promise<void>(resolve => { signal = resolve; }); const normal = boundary.execute.getMockImplementation()!;
  boundary.execute.mockImplementation((command, args) => command === "hotlist.import.apply" ? new Promise(resolve => { finish = resolve; signal(); }) : normal(command, args));
  const applying = c.apply(); await started; c.dispose(); const count = publish.mock.calls.length;
  manager.edit({ name: "New retained manager draft" });
  finish({ FavoritesImportApplied: { preview: "p1", revision: "r2", favorite_ids: ["saved"], group_ids: [], undo_token: "late-whole-import" } }); await applying;
  expect(manager.snapshot().feedback).toMatchObject({ revision: "r2", undo_token: "late-whole-import" });
  expect(manager.snapshot()).toMatchObject({ dirty: true, draft: { name: "New retained manager draft" } });
  expect(publish).toHaveBeenCalledTimes(count); expect(c.snapshot().imported).toBeNull(); manager.dispose();
});
