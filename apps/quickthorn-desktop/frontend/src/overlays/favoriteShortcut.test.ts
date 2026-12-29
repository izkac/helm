import { beforeEach, expect, it, vi } from "vitest";
import type { BindingPreview, Command, CommandInfo, Query } from "../generated/api";
import { SettingsSaveTracker } from "./settingsStatus";
const boundary = vi.hoisted(() => ({ query: vi.fn(), dispatch: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.dispatch }));
const { FavoriteShortcutController } = await import("./favoriteShortcut");
const { bindingPreviewWarnings, favoriteBindingLabel } = await import("./favoriteBindings");
let preview: BindingPreview, commands: CommandInfo[];
const key = { key: "H", ctrlKey: true, shiftKey: true, altKey: false };
beforeEach(() => {
  boundary.query.mockReset(); boundary.dispatch.mockReset();
  commands = [{ id: "hotlist.go", title: "Go", category: "Hotlist", args_schema: {}, bindings: ["Ctrl+Shift+H"], binding_details: [{ chord: "Ctrl+Shift+H", args: { id: "a" }, target: { kind: "favorite", id: "a", name: "Archive" } }] }];
  preview = { chord: "Ctrl+Shift+H", command: "hotlist.go", args: { id: "a" }, compositions: [{ composition: "desktop", displaced_bindings: [] }, { composition: "terminal", displaced_bindings: [] }], host_warnings: [] };
  boundary.query.mockImplementation(async (q: Query) => typeof q !== "string" && "BindingPreview" in q ? { BindingPreview: preview } : { Commands: commands });
  boundary.dispatch.mockResolvedValue({ KeymapRebound: { displaced: [] } });
});
function controller() { const written = vi.fn(); const state = new FavoriteShortcutController(() => {}, written, "windows"); state.setTarget("a", "Archive", ["Ctrl+1"]); return { state, written }; }
it.each(["rebind", "partial-reset", "remove"] as const)("5.6 Settings records a failed %s while preserving its field error and accepted-write refresh", async failure => {
  const tracker = new SettingsSaveTracker(() => {}), written = vi.fn();
  const state = new FavoriteShortcutController(() => {}, written, "windows", write => tracker.track(write));
  state.setTarget("a", "Archive", ["Ctrl+1"]);
  boundary.dispatch.mockImplementation(async (q: Command) => {
    if (failure === "rebind" || (typeof q !== "string" && "ResetKeymap" in q)) throw new Error("Durable keymap locked");
    return { KeymapRebound: { displaced: [] } };
  });
  if (failure === "remove") await state.remove("Ctrl+1");
  else { state.arm("Ctrl+1"); await state.capture(key); await state.confirm(); }
  expect(state.snapshot().error).toContain("Durable keymap locked");
  expect(tracker.state()).toEqual({ kind: "error", reason: "Durable keymap locked" });
  expect(written).toHaveBeenCalledTimes(failure === "partial-reset" ? 1 : 0);
});
it("5.6 tracks the complete Change write through the existing Settings owner until both writes and refresh settle", async () => {
  const events: string[] = [];
  const track = <A extends unknown[], R>(write: (...args: A) => Promise<R>) => async (...args: A): Promise<R> => {
    events.push("tracking"); try { return await write(...args); } finally { events.push("settled"); }
  };
  const state = new FavoriteShortcutController(() => {}, () => { events.push("refresh"); }, "windows", track);
  state.setTarget("a", "Archive", ["Ctrl+1"]); state.arm("Ctrl+1"); await state.capture(key);
  boundary.dispatch.mockImplementation(async (q: Command) => { events.push(typeof q !== "string" && "RebindKey" in q ? "rebind" : "reset"); return { KeymapRebound: { displaced: [] } }; });
  await state.confirm(); expect(events).toEqual(["tracking", "rebind", "reset", "refresh", "settled"]);
});
it("5.6 cancels capture without resolving or executing the candidate and previews its exact ID with host advisory", async () => {
  const { state } = controller(); state.arm(); await state.capture({ ...key, key: "Escape" });
  expect(state.snapshot().armed).toBe(false); expect(boundary.query).not.toHaveBeenCalled();
  state.arm(); await state.capture(key);
  expect(boundary.query).toHaveBeenCalledWith({ BindingPreview: { chord: "Ctrl+Shift+H", command: "hotlist.go", args: { id: "a" }, host: "windows" } });
  expect(boundary.dispatch).not.toHaveBeenCalled();
});
it("5.6 Change accepts the new chord before resetting only the old chord and refreshes live target bindings", async () => {
  const { state, written } = controller(); state.arm("Ctrl+1"); await state.capture(key); await state.confirm();
  expect(boundary.dispatch.mock.calls.map(([q]) => q)).toEqual([
    { RebindKey: { chord: "Ctrl+Shift+H", command: "hotlist.go", args: { id: "a" } } }, { ResetKeymap: { chord: "Ctrl+1" } },
  ]);
  expect(written).toHaveBeenCalledTimes(1); expect(state.snapshot().bindings).toEqual(["Ctrl+Shift+H"]);
});
it("5.6 failed new writes retain the old shortcut and same-chord replacement never resets its accepted binding", async () => {
  const { state, written } = controller(); state.arm("Ctrl+1"); await state.capture(key);
  boundary.dispatch.mockRejectedValueOnce(new Error("Write refused")); await state.confirm();
  expect(boundary.dispatch).toHaveBeenCalledTimes(1); expect(written).not.toHaveBeenCalled();
  expect(state.snapshot()).toMatchObject({ error: "Write refused", bindings: ["Ctrl+1"], preview });
  boundary.dispatch.mockClear(); state.arm("Ctrl+Shift+H"); await state.capture(key); await state.confirm();
  expect(boundary.dispatch.mock.calls.map(([q]) => q)).toEqual([{ RebindKey: { chord: "Ctrl+Shift+H", command: "hotlist.go", args: { id: "a" } } }]);
});
it("5.6 reports a partial Change if old reset fails and still refreshes the actual registry", async () => {
  const { state, written } = controller(); state.arm("Ctrl+1"); await state.capture(key);
  boundary.dispatch.mockImplementation(async (q: Command) => { if (typeof q !== "string" && "ResetKeymap" in q) throw new Error("Old override locked"); return { KeymapRebound: { displaced: [] } }; });
  await state.confirm();
  expect(state.snapshot().error).toContain("Bound Ctrl+Shift+H; could not remove Ctrl+1");
  expect(written).toHaveBeenCalledTimes(1); expect(state.snapshot().bindings).toEqual(["Ctrl+Shift+H"]);
});
it("5.6 selection changes cancel a pending preview and release busy state without adopting its stale target", async () => {
  const { state } = controller(); let finish!: (value: unknown) => void;
  boundary.query.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  state.arm(); const capture = state.capture(key); state.setTarget("b", "Other", []);
  finish({ BindingPreview: preview }); await capture;
  expect(state.snapshot()).toMatchObject({ id: "b", busy: false, preview: null, armed: false });
  await state.confirm(); expect(boundary.dispatch).not.toHaveBeenCalled();
});
it.each(["confirm", "remove"] as const)("5.6 stale accepted %s cannot replace another target's pending preview or busy state", async operation => {
  const { state, written } = controller();
  if (operation === "confirm") { state.arm(); await state.capture(key); }
  let finishWrite!: (value: unknown) => void, finishPreview!: (value: unknown) => void;
  let entered!: () => void; const sending = new Promise<void>(resolve => { entered = resolve; });
  boundary.dispatch.mockImplementationOnce(() => new Promise(resolve => { finishWrite = resolve; entered(); }));
  const oldWrite = operation === "confirm" ? state.confirm() : state.remove("Ctrl+1");
  await sending;
  state.setTarget("b", "Other", []);
  boundary.query.mockImplementation(async (q: Query) => {
    if (typeof q !== "string" && "BindingPreview" in q) return new Promise(resolve => { finishPreview = resolve; });
    return { Commands: commands };
  });
  state.arm(); const newPreview = state.capture(key);
  finishWrite({ KeymapRebound: { displaced: [] } }); await oldWrite;
  expect(written).toHaveBeenCalledTimes(1);
  expect(state.snapshot()).toMatchObject({ id: "b", busy: true, preview: null, error: null, notice: null });
  const next = { ...preview, args: { id: "b" } }; finishPreview({ BindingPreview: next }); await newPreview;
  expect(state.snapshot()).toMatchObject({ id: "b", busy: false, preview: next, notice: null });
});
it("5.6 disposing an accepted pending write suppresses field publication while still refreshing the shared registry", async () => {
  const publish = vi.fn(), written = vi.fn();
  const state = new FavoriteShortcutController(publish, written, "windows"); state.setTarget("a", "Archive", []); state.arm(); await state.capture(key);
  let finish!: (value: unknown) => void;
  let entered!: () => void; const sending = new Promise<void>(resolve => { entered = resolve; });
  boundary.dispatch.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; entered(); }));
  const writing = state.confirm(); await sending; state.dispose(); const publications = publish.mock.calls.length;
  finish({ KeymapRebound: { displaced: [] } }); await writing;
  expect(publish.mock.calls.length).toBe(publications); expect(written).toHaveBeenCalledTimes(1);
});
it("5.6 removal resets exactly one chord and exposes all composition conflicts and host warnings", async () => {
  const { state } = controller(); await state.remove("Ctrl+1");
  expect(boundary.dispatch).toHaveBeenCalledWith({ ResetKeymap: { chord: "Ctrl+1" } });
  const displaced = { command: "hotlist.go", binding: { chord: "Ctrl+H", args: { id: "different" }, target: { kind: "favorite" as const, id: "different", name: "Other favorite" } } };
  preview.compositions[0].displaced_bindings.push(displaced); preview.compositions[0].shadowing_prefix = displaced;
  preview.compositions[1].quick_key_overlap = { chord: "Alt+1", id: "slot", name: "Quick slot", slot: 1 };
  preview.host_warnings = [{ host: "windows", chord: "Ctrl+H", documentation: "https://example.test/host", reason: "Host reserved" }];
  const warnings = bindingPreviewWarnings(preview);
  expect(warnings).toHaveLength(4); expect(warnings.join(" ")).toContain("Other favorite");
  expect(warnings.join(" ")).toContain("shadowed by prefix"); expect(warnings.join(" ")).toContain("Terminal"); expect(warnings.join(" ")).toContain("Host reserved");
  expect(favoriteBindingLabel({ kind: "missing", id: "gone" })).toContain("Missing favorite");
  expect(favoriteBindingLabel({ kind: "unavailable", id: "a", diagnostic: "Bad store" })).toContain("Bad store");
  expect(favoriteBindingLabel({ kind: "needs_repair", id: "a", name: "Old", reason: "Native encoding" })).toContain("Needs repair");
  expect(favoriteBindingLabel({ kind: "unsupported", reason: "Old arguments" })).toContain("Unsupported");
});
