import { expect, it, vi } from "vitest";
import type { Command, Query, QueryResult } from "../generated/api";
const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
const { FavoriteShortcutController } = await import("./favoriteShortcut");
it("5.6 two fields preserve the later favorite binding when Change resets its old chord", async () => {
  const bindings = new Map([["Alt+H", "a"]]);
  let release!: () => void;
  const waiting = new Promise<void>(resolve => { release = resolve; });
  let entered!: () => void;
  const firstEntered = new Promise<void>(resolve => { entered = resolve; });
  boundary.send.mockImplementation(async (command: Command): Promise<QueryResult | null> => {
    if (typeof command !== "string" && "RebindKey" in command) {
      const binding = command.RebindKey, id = (binding.args as { id: string }).id;
      if (id === "a") { entered(); await waiting; }
      bindings.set(binding.chord, id); return { KeymapRebound: { displaced: [] } };
    }
    if (typeof command !== "string" && "ResetKeymap" in command) { bindings.delete(command.ResetKeymap.chord!); return null; }
    throw new Error("Unexpected command");
  });
  boundary.query.mockImplementation(async (q: Query): Promise<QueryResult> => {
    if (typeof q !== "string" && "BindingPreview" in q) return { BindingPreview: { ...q.BindingPreview, args: q.BindingPreview.args,
      compositions: [{ composition: "desktop", displaced_bindings: [] }, { composition: "terminal", displaced_bindings: [] }], host_warnings: [] } };
    return { Commands: [{ id: "hotlist.go", title: "Go", category: "Hotlist", args_schema: {}, bindings: [...bindings.keys()],
      binding_details: [...bindings].map(([chord, id]) => ({ chord, args: { id }, target: { kind: "favorite", id, name: id } })) }] };
  });
  const a = new FavoriteShortcutController(() => {}, () => {}, "windows");
  const b = new FavoriteShortcutController(() => {}, () => {}, "windows");
  a.setTarget("a", "A", ["Alt+H"]); b.setTarget("b", "B", []);
  a.arm("Alt+H"); await a.capture({ key: "F", ctrlKey: true, altKey: false, shiftKey: false });
  const changeA = a.confirm(); await firstEntered;
  b.arm(); await b.capture({ key: "H", altKey: true, ctrlKey: false, shiftKey: false }); const assignB = b.confirm();
  release(); await Promise.all([changeA, assignB]);
  expect([...bindings]).toEqual([["Ctrl+F", "a"], ["Alt+H", "b"]]);
});
