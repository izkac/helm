import { beforeEach, expect, it, vi } from "vitest";
import { CoreError } from "../coreError";
const boundary = vi.hoisted(() => ({ query: vi.fn(), execute: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandGateway", () => ({ execute: boundary.execute, coreCommands: { capture: (read: () => unknown) => read() } }));
const { FavoritesManagerController } = await import("./favoritesManager");
const failure = (kind: "destination_exists" | "forbidden_destination" | "timeout") => new CoreError({ kind: { FavoritesInterchange: { error: { kind } } }, reason: "safe", action: null, target: null });
const result = { FavoritesExported: { format: "gtk", written: 3, dropped: { aliases: 2, dynamic_targets: 1, groups: 2, pairs: 1, quick_keys: 3, unresolved: 0 } } };
beforeEach(() => { boundary.query.mockReset(); boundary.execute.mockReset(); boundary.execute.mockResolvedValue(result); });
const wizard = () => new FavoritesManagerController(() => {}, () => {}).interchange("export", () => {});
it("exports only on confirmation with overwrite false and shows the actual dropped summary", async () => {
  const c = wizard(); c.path("C:\\owned\\bookmarks"); c.format("gtk"); expect(boundary.execute).not.toHaveBeenCalled(); await c.export();
  expect(boundary.execute).toHaveBeenCalledWith("hotlist.export", { format: "gtk", path: "C:\\owned\\bookmarks", overwrite: false }); expect(c.snapshot().exported).toEqual(result.FavoritesExported); c.dispose();
});
it("asks only for typed DestinationExists and requires explicit retry without stale path approval", async () => {
  const c = wizard(); c.path("existing.toml"); boundary.execute.mockRejectedValueOnce(failure("destination_exists")); await c.export(); expect(c.snapshot().overwrite).toBe(true);
  expect(boundary.execute).toHaveBeenCalledTimes(1); await c.export(true); expect(boundary.execute).toHaveBeenLastCalledWith("hotlist.export", { format: "quickthorn", path: "existing.toml", overwrite: true });
  boundary.execute.mockRejectedValueOnce(failure("destination_exists")); await c.export(); c.path("another.toml"); await c.export(true); expect(boundary.execute).toHaveBeenCalledTimes(3); expect(c.snapshot().overwrite).toBe(false); c.dispose();
});
it("keeps destination and format after refusal, never treats timeout as overwrite permission, and ignores a closed result", async () => {
  const c = wizard(); c.path("hotlist.toml"); c.format("gtk"); boundary.execute.mockRejectedValueOnce(failure("forbidden_destination")); await c.export(); expect(c.snapshot()).toMatchObject({ path: "hotlist.toml", format: "gtk", overwrite: false, exported: null }); expect(c.snapshot().error).toContain("store");
  boundary.execute.mockRejectedValueOnce(failure("timeout")); await c.export(); expect(c.snapshot().overwrite).toBe(false); expect(c.snapshot().error).toContain("timed out");
  let finish!: (value: unknown) => void; boundary.execute.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; })); const pending = c.export(); c.dispose(); finish(result); await pending; expect(c.snapshot().exported).toBeNull();
});
