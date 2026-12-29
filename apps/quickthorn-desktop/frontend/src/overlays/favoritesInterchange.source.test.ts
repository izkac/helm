import { beforeEach, expect, it, vi } from "vitest";
import type { FavoritesImportPreviewWindow, FolderOpenContext, Query } from "../generated/api";
import { CoreError } from "../coreError";
const boundary = vi.hoisted(() => ({ query: vi.fn(), execute: vi.fn(), capture: vi.fn((read: () => unknown) => read()) }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandGateway", () => ({ execute: boundary.execute, coreCommands: { capture: boundary.capture } }));
const { FavoritesManagerController } = await import("./favoritesManager");
const context: FolderOpenContext = { source: { pane: "right", tab: 19, route_generation: 7 }, other: { pane: "left", tab: 5, route_generation: 4 } };
export const preview = (): FavoritesImportPreviewWindow => ({ preview: "p1", source: "total_commander", state: "ready", candidates: [], counts: {}, note_counts: {}, reports: [], options: {}, limits_exceeded: false, offset: 0, total: 0, store_revision: "r1", digest: "d1" });
function wizard() { return new FavoritesManagerController(() => {}, () => {}, context).interchange("import", () => {}); }
beforeEach(() => {
  boundary.query.mockReset(); boundary.execute.mockReset(); boundary.capture.mockClear();
  boundary.query.mockImplementation(async (q: Query) => {
    if (typeof q === "object" && "Commands" in q) return { Commands: [{ id: "hotlist.import.preview", favorites_import_sources: [{ source: "explorer", unavailable_reason: { kind: "source_unavailable", source: "explorer", platform: "linux" } }] }] };
    if (typeof q === "object" && "FavoritesImportPreview" in q) return { FavoritesImportPreview: preview() };
    if (typeof q === "object" && "FolderContext" in q) return { FolderContext: context };
    if (typeof q === "object" && "ListWindow" in q) return { Window: { source_id: 3, generation: 8, cursor_index: 4 } };
    if (typeof q === "object" && "ExportFiles" in q) return { FileExport: { ...q.ExportFiles, entries: [{ os_path: "C:\\owned\\wincmd.ini", path: "/virtual/must-not-use", name: "wincmd.ini" }] } };
    throw new Error("unexpected query");
  });
  boundary.execute.mockImplementation(async (id: string) => id === "hotlist.import.preview" ? { FavoritesImportStarted: { preview: "p1", state: "pending" } } : null);
});
it("opens a source without reading it and uses authoritative platform availability", async () => {
  const c = wizard(); await c.initialize(); c.source("total_commander"); c.path("C:\\owned\\wincmd.ini");
  expect(c.snapshot().sources.map(s => s.id)).not.toContain("explorer");
  expect(boundary.execute).not.toHaveBeenCalled();
  await c.preview();
  expect(boundary.execute).toHaveBeenCalledWith("hotlist.import.preview", { source: "total_commander", path: "C:\\owned\\wincmd.ini", options: {} });
  expect(c.snapshot().page?.state).toBe("ready");
  c.dispose();
});
it("captures exactly one generation-checked native file without opening its content", async () => {
  const c = wizard(); await c.useSelected();
  expect(c.snapshot().path).toBe("C:\\owned\\wincmd.ini");
  expect(boundary.query).toHaveBeenCalledWith({ ExportFiles: { pane: "right", tab: 19, source_id: 3, generation: 8, fallback_index: 4, require_native: true } });
  expect(boundary.execute).not.toHaveBeenCalled();
  boundary.query.mockResolvedValueOnce({ FolderContext: { ...context, source: { ...context.source, route_generation: 9 } } });
  await c.useSelected(); expect(c.snapshot().error).toContain("changed"); expect(c.snapshot().path).toBe("C:\\owned\\wincmd.ini");
  c.dispose();
});
it("keeps input and asks for encoding only after a typed encoding refusal", async () => {
  const c = wizard(); c.path("C:\\owned\\legacy.ini"); expect(c.snapshot().needsEncoding).toBe(false);
  boundary.query.mockResolvedValueOnce({ FavoritesImportPreview: { ...preview(), state: "failed", error: { kind: "encoding", encoding: "required" } } });
  await c.preview(); expect(c.snapshot()).toMatchObject({ needsEncoding: true, path: "C:\\owned\\legacy.ini", busy: false });
  c.encoding("windows-1250"); await c.preview();
  expect(boundary.execute).toHaveBeenCalledWith("hotlist.import.preview", { source: "total_commander", path: "C:\\owned\\legacy.ini", options: { encoding: "windows-1250" } });
  c.dispose();
});
it("retires a preview whose start resolves after closing and never publishes it", async () => {
  let finish!: (value: unknown) => void;
  boundary.execute.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  const publish = vi.fn(), c = new FavoritesManagerController(() => {}, () => {}, context).interchange("import", publish);
  c.path("C:\\owned\\wincmd.ini"); const pending = c.preview(); c.dispose(); const count = publish.mock.calls.length;
  finish({ FavoritesImportStarted: { preview: "late", state: "pending" } }); await pending;
  expect(boundary.execute).toHaveBeenCalledWith("hotlist.import.cancel", { preview: "late" });
  expect(publish).toHaveBeenCalledTimes(count);
  expect(boundary.query.mock.calls.some(([q]) => q.FavoritesImportPreview)).toBe(false);
});
it("rejects multiple or non-native selected files without replacing the path", async () => {
  const c = wizard(); c.path("retained.ini");
  const normal = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async q => typeof q === "object" && "ExportFiles" in q ? { FileExport: { entries: [{ os_path: "one" }, { os_path: "two" }] } } : normal(q));
  await c.useSelected(); expect(c.snapshot().error).toContain("one"); expect(c.snapshot().path).toBe("retained.ini");
  boundary.query.mockImplementation(async q => typeof q === "object" && "ExportFiles" in q ? { FileExport: { ...q.ExportFiles, entries: [{ path: "/virtual" }] } } : normal(q));
  await c.useSelected(); expect(c.snapshot().error).toContain("native"); expect(c.snapshot().path).toBe("retained.ini"); c.dispose();
});
it("completes local parent folders with a bounded window and retires completion on input change", async () => {
  const c = wizard(); c.path("C:\\owned\\w");
  boundary.execute.mockImplementation(async (id, args) => id === "folders.resolve" ? { FolderDestination: { target: { kind: "local", segments: [] } } } : id === "folders.complete" ? { FolderCompletion: { ...args, status: "ready", rows: [], scanned: 0, incomplete: false } } : null);
  await c.complete();
  expect(boundary.execute).toHaveBeenCalledWith("folders.complete", expect.objectContaining({ text: "C:\\owned\\w", context, len: 20 }));
  const intent = c.snapshot().completion?.intent; expect(intent).toBeTruthy(); c.path("C:\\other\\source.ini");
  expect(boundary.execute).toHaveBeenCalledWith("folders.cancel", { intent });
  expect(boundary.execute.mock.calls.some(([id]) => id === "hotlist.import.preview")).toBe(false); c.dispose();
});
it("retains source inputs when core rejects the source", async () => {
  const c = wizard(); c.path("missing.ini"); boundary.execute.mockRejectedValueOnce(new CoreError({ kind: { FavoritesInterchange: { error: { kind: "io", operation: "read_source" } } }, reason: "safe", action: null, target: null }));
  await c.preview(); expect(c.snapshot()).toMatchObject({ path: "missing.ini", busy: false }); expect(c.snapshot().error).toContain("read"); c.dispose();
});
it("captures context and native selection in one gateway turn without recursively entering its queue", async () => {
  const c = new FavoritesManagerController(() => {}, () => {}).interchange("import", () => {}); await c.useSelected();
  expect(c.snapshot().path).toBe("C:\\owned\\wincmd.ini"); expect(boundary.capture).toHaveBeenCalledTimes(1); c.dispose();
});
it("chooses a completed native parent using core editable text instead of a virtual display path", async () => {
  const c = wizard(); c.path("C:\\owned\\fo"); const target = { kind: "local", segments: [{ kind: "text", value: "C" }] };
  boundary.execute.mockImplementation(async (id, args) => id === "folders.resolve" ? { FolderDestination: { target } } : id === "folders.complete" ? { FolderCompletion: { ...args, status: "complete", rows: [{ name: "folder", destination: { path: "/C/owned/folder", target, source: "all" } }], scanned: 1, incomplete: false } } : null);
  await c.complete(); boundary.query.mockImplementationOnce(async q => ({ TransferDestination: { generation: q.ResolveTransferDestination.query.generation, destination: { editable_text: "C:\\owned\\folder\\", availability: { kind: "available" } } } }));
  await c.useCompletion(0); expect(c.snapshot().path).toBe("C:\\owned\\folder\\"); expect(boundary.execute.mock.calls.some(([id]) => id === "hotlist.import.preview")).toBe(false); c.dispose();
});
