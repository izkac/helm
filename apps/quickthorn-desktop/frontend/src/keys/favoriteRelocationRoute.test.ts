import { beforeEach, expect, it, vi } from "vitest";
import type { FolderOpenContext, FolderOpenResult, HotlistGoArgs } from "../generated/api";
const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
const { ChordResolver } = await import("./resolver");
const { coreCommands } = await import("../coreCommandGateway");
const { routeKeyDown } = await import("./keyboardRoute");
const context: FolderOpenContext = { source: { pane: "right", tab: 17, route_generation: 3 }, other: { pane: "left", tab: 2, route_generation: 8 } };
const result: FolderOpenResult = { intent: "original-offer-intent", status: "failed", error: { kind: "Vfs", reason: "Missing", action: null, target: null }, relocation: { status: "offered", favorite_id: "saved", candidate: "C:/renamed", token: "original-opaque-token", expires_at: "9999999999999" } };
const key = { key: "j", ctrlKey: true, altKey: false, shiftKey: false, metaKey: false, preventDefault() {} };
beforeEach(async () => { await coreCommands.awaitIdle(); boundary.query.mockReset(); boundary.send.mockReset(); });
function deferred<T>() { let resolve!: (value: T) => void; return { promise: new Promise<T>(yes => { resolve = yes; }), resolve }; }
async function settle() { for (let n = 0; n < 30; n++) await Promise.resolve(); }
it.each<HotlistGoArgs>([{ id: "saved", mode: "other_new_tab" }, { name: "Legacy archive", mode: "other_new_tab" }])("6.2 actual resolver/gateway keeps original capture and binding arguments %j while active pane changes before delayed lookup", async args => {
  const capture = deferred<any>(), lookup = deferred<any>(); const trace: string[] = []; let active = "right";
  boundary.query.mockImplementation(async (q: any) => {
    if (q.ResolveChord) return { ChordResolution: { Command: { id: "hotlist.go", args } } };
    if (q.FolderContext) { trace.push("capture:" + active); return capture.promise; }
    if (q.FolderOpen) { trace.push("poll:" + q.FolderOpen.intent); return lookup.promise; }
    throw new Error("Unexpected query " + JSON.stringify(q));
  });
  boundary.send.mockImplementation(async (c: any) => {
    trace.push(c.Execute.id);
    if (c.Execute.id === "panel.switch") { active = "left"; return "Ok"; }
    return { FolderOpen: { intent: result.intent, status: "pending" } };
  });
  const resolver = new ChordResolver(); const outcome = resolver.feed(key); await settle();
  const switching = coreCommands.execute("panel.switch"); await settle();
  expect(trace).toEqual(["capture:right"]);
  capture.resolve({ FolderContext: context }); await switching;
  await new Promise(resolve => setTimeout(resolve, 35)); lookup.resolve({ FolderOpen: result });
  expect(await outcome).toEqual({ kind: "needsRelocation", handoff: { result, context, args } });
  expect(active).toBe("left");
  expect(boundary.send.mock.calls.map(([c]) => c)).toEqual([
    { Execute: { id: "hotlist.go", args, binding_chord: "Ctrl+J" } }, { Execute: { id: "panel.switch" } },
  ]);
  expect(trace).toEqual(["capture:right", "hotlist.go", "panel.switch", "poll:" + result.intent]);
});
it("6.2 keyboard route forwards the original relocation handoff to the shell without an ordinary success/failure", async () => {
  const handoff = { result, context, args: { id: "saved" } }; const adopted = vi.fn(), executed = vi.fn(), failed = vi.fn();
  await routeKeyDown(key as any, {
    overlays: () => ({}), activeTab: () => 17,
    gate: { pending: () => null, mark: () => ({ tab: 17, executions: 0, invalidations: 0 }), noteExecution: vi.fn() },
    feed: async () => ({ kind: "needsRelocation", handoff }), setPending: vi.fn(), onRelocation: adopted,
    onExecuted: executed, onFailed: failed, onNeedsHotlist: vi.fn(), onNeedsName: vi.fn(), onNeedsRename: vi.fn(), onUnbound: vi.fn(),
  } as any);
  expect(adopted).toHaveBeenCalledExactlyOnceWith(handoff); expect(executed).not.toHaveBeenCalled(); expect(failed).not.toHaveBeenCalled();
});
it("6.2 a delayed older binding result cannot present its retired offer after a newer activation", async () => {
  const oldLookup = deferred<any>(); let dispatches = 0;
  boundary.query.mockImplementation((q: any) => q.ResolveChord ? { ChordResolution: { Command: { id: "hotlist.go", args: { id: "saved", context } } } }
    : q.FolderOpen ? oldLookup.promise : Promise.reject(new Error("Unexpected query")));
  boundary.send.mockImplementation(async () => ({ FolderOpen: ++dispatches === 1 ? { intent: result.intent, status: "pending" } : { ...result, intent: "newer-intent" } }));
  const resolver = new ChordResolver(), old = resolver.feed(key); await settle();
  await new Promise(resolve => setTimeout(resolve, 35));
  expect(await resolver.feed(key)).toMatchObject({ kind: "needsRelocation", handoff: { result: { intent: "newer-intent" } } });
  oldLookup.resolve({ FolderOpen: result }); expect(await old).toEqual({ kind: "ignored" });
});
