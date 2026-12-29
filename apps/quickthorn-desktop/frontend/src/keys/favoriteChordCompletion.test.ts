import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  ApiError, Command, FolderOpenContext, FolderOpenResult, HotlistGoArgs, Query, QueryResult, WorkspaceSnapshot,
} from "../generated/api";
import { CoreError } from "../coreError";
import type { CoreCommandGateway as Gateway } from "../coreCommandGateway";
import { routeKeyDown, type KeyboardRouteDeps } from "./keyboardRoute";

// Real resolver/route and serialized command queue; only the transport is held.
// The original RED reported execution before the pending receipt was consumed.
const { queryMock, executeMock, captureMock, activationMock } = vi.hoisted(() => ({
  queryMock: vi.fn(), executeMock: vi.fn(), captureMock: vi.fn(), activationMock: vi.fn(),
}));
vi.mock("../api", () => ({ query: (...args: unknown[]) => queryMock(...args) }));
vi.mock("../coreCommandGateway", () => ({
  execute: (...args: unknown[]) => executeMock(...args),
  executeFavoriteActivation: (...args: unknown[]) => activationMock(...args),
  coreCommands: { capture: (read: () => Promise<unknown>) => captureMock(read) },
}));
const { ChordResolver } = await import("./resolver");
const { CoreCommandGateway } = await vi.importActual<typeof import("../coreCommandGateway")>("../coreCommandGateway");

const favoriteId = "bound-favorite-exact-id";
const chord = "Alt+Shift+H";
const original: FolderOpenContext = {
  source: { pane: "right", tab: 27, route_generation: 4 },
  other: { pane: "left", tab: 3, route_generation: 12 },
};
const later: FolderOpenContext = {
  source: { pane: "left", tab: 99, route_generation: 19 },
  other: { pane: "right", tab: 42, route_generation: 20 },
};
const pending: FolderOpenResult = { intent: "bound-id-open", status: "pending", tab: original.source.tab, connection_attempt: 61 };
const opened: FolderOpenResult = { intent: pending.intent, status: "opened", tab: original.source.tab };
const workspace: WorkspaceSnapshot = {
  active_side: "left",
  left: { side: "left", active_tab: later.source.tab, tabs: [
    { tab: original.other.tab, route: { kind: "file", path: "/original-other" } },
    { tab: later.source.tab, route: { kind: "file", path: "/later-active-left" } },
  ] },
  right: { side: "right", active_tab: later.other.tab, tabs: [
    { tab: original.source.tab, route: { kind: "file", path: "/accepted-favorite" } },
    { tab: later.other.tab, route: { kind: "file", path: "/later-active-right" } },
  ] },
};
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}
const settle = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };
let poll: ReturnType<typeof deferred<QueryResult>>, currentContext: FolderOpenContext;
let bindingArgs: HotlistGoArgs;
let gateway: Gateway;
const sender = vi.fn();
const routes: Promise<void>[] = [];

beforeEach(() => {
  vi.useFakeTimers(); routes.length = 0;
  queryMock.mockReset(); executeMock.mockReset(); captureMock.mockReset(); activationMock.mockReset(); sender.mockReset();
  poll = deferred<QueryResult>(); currentContext = original; bindingArgs = { id: favoriteId };
  queryMock.mockImplementation(async (request: Query): Promise<QueryResult> => {
    if (typeof request === "object" && "ResolveChord" in request) {
      const help = request.ResolveChord.sequence.at(-1) === "F1";
      return { ChordResolution: { Command: { id: help ? "ui.help_open" : "hotlist.go", args: help ? {} : { ...bindingArgs } } } };
    }
    if (typeof request === "object" && "FolderContext" in request) {
      const pane = request.FolderContext.pane;
      return { FolderContext: pane && pane !== currentContext.source.pane
        ? { source: currentContext.other, other: currentContext.source } : currentContext };
    }
    if (typeof request === "object" && "FolderOpen" in request) return poll.promise;
    if (request === "Workspace") return { Workspace: workspace };
    throw new Error(`Unexpected query in bound-ID product route: ${JSON.stringify(request)}`);
  });
  sender.mockImplementation(async (command: Command): Promise<QueryResult | null> => {
    return typeof command === "object" && "Execute" in command && command.Execute.id === "hotlist.go" ? { FolderOpen: pending } : null;
  });
  gateway = new CoreCommandGateway(command => sender(command), request => queryMock(request));
  executeMock.mockImplementation((id: string, args?: unknown, origin?: string) => gateway.execute(id, args, origin));
  activationMock.mockImplementation((args: HotlistGoArgs, origin?: string) => gateway.favoriteActivation(args, origin));
  captureMock.mockImplementation((read: () => Promise<unknown>) => gateway.capture(read));
});
afterEach(async () => {
  // Release a held transport even if an assertion fails; no real sleeps or
  // network service, and no permanently pending operation in later cases.
  poll.resolve({ FolderOpen: opened });
  await settle(); await vi.runOnlyPendingTimersAsync(); await Promise.allSettled(routes);
  vi.clearAllTimers(); vi.useRealTimers();
});

function harness(options: ConstructorParameters<typeof ChordResolver>[0] = {}) {
  const resolver = new ChordResolver(options);
  const onExecuted = vi.fn((..._args: unknown[]) => {});
  const onFailed = vi.fn((..._args: unknown[]) => {});
  const onNeedsHotlist = vi.fn(), onNeedsName = vi.fn(), onUnbound = vi.fn(), noteExecution = vi.fn();
  const deps: KeyboardRouteDeps = {
    overlays: () => ({ introOpen: false, namePromptOpen: false, paletteOpen: false, helpOpen: false,
      hotlistOpen: false, historyOpen: false, locationsOpen: false, settingsOpen: false,
      viewerOpen: false, findOpen: false, multiRenameOpen: false, connectionsOpen: false, contextMenuOpen: false }),
    activeTab: () => currentContext.source.tab,
    gate: { mark: tab => ({ tab, executions: 0, invalidations: 0 }), noteExecution,
      pending: () => null, request: () => false },
    feed: event => resolver.feed(event), setPending: vi.fn(), onExecuted, onFailed,
    onNeedsHotlist, onNeedsName, onNeedsRename: vi.fn(), onUnbound,
  };
  function press(key = "H", favorite = true) {
    const route = routeKeyDown({ key, ctrlKey: false, altKey: favorite, shiftKey: favorite,
      preventDefault: vi.fn() }, deps);
    routes.push(route); return route;
  }
  return { deps, press, onExecuted, onFailed, onNeedsHotlist, onNeedsName, onUnbound, noteExecution };
}

describe("5.4 bound favorite receipt completion through the real keyboard route", () => {
  it("does not report executed/refetch-ready or invalidate the chosen-set mark while the actual intent is Pending", async () => {
    const h = harness(); const route = h.press(); await settle();
    expect(activationMock).toHaveBeenCalledWith({ id: favoriteId }, chord);
    expect(sender).toHaveBeenCalledWith({ Execute: { id: "hotlist.go", args: { id: favoriteId }, binding_chord: chord } });
    expect(queryMock.mock.calls.filter(([request]) => typeof request === "object" && "FolderContext" in request)).toEqual([[{ FolderContext: {} }]]);
    expect(h.onExecuted).not.toHaveBeenCalled(); expect(h.noteExecution).not.toHaveBeenCalled();
    await vi.runOnlyPendingTimersAsync();
    expect(queryMock).toHaveBeenCalledWith({ FolderOpen: { intent: pending.intent } });
    expect(h.onExecuted).not.toHaveBeenCalled();
    poll.resolve({ FolderOpen: opened }); await route;
    expect(h.onExecuted).toHaveBeenCalledTimes(1); expect(h.noteExecution).toHaveBeenCalledTimes(1);
    expect(h.onNeedsHotlist).not.toHaveBeenCalled();
  });

  it("releases the shared command queue and leaves normal keyboard input responsive during the held folder read", async () => {
    const h = harness(); h.press(); await settle(); await vi.runOnlyPendingTimersAsync();
    const help = h.press("F1", false); await settle();
    expect(sender).toHaveBeenCalledWith({ Execute: { id: "ui.help_open", args: {}, binding_chord: "F1" } });
    expect(h.onExecuted.mock.calls.some(call => call[0] === "ui.help_open")).toBe(true);
    expect(h.onExecuted.mock.calls.some(call => call[0] === "hotlist.go")).toBe(false);
    await help;
  });

  it("delivers the terminal receipt with captured tab 27 even after active pane/tab changes to 99", async () => {
    const h = harness(); const route = h.press(); await settle(); await vi.runOnlyPendingTimersAsync();
    currentContext = later; poll.resolve({ FolderOpen: opened }); await route;
    const call = h.onExecuted.mock.calls.find(args => args[0] === "hotlist.go");
    // The existing shell callback must receive the actual receipt somewhere in
    // its additive arguments; deriving the current active tab cannot satisfy it.
    expect(call).toEqual(expect.arrayContaining([expect.objectContaining({ intent: pending.intent, tab: original.source.tab })]));
    expect(h.onNeedsHotlist).not.toHaveBeenCalled();
  });

  it("preserves a supplied context without recapturing it", async () => {
    bindingArgs = { id: favoriteId, context: original };
    const h = harness(); const route = h.press(); await settle(); await vi.runOnlyPendingTimersAsync();
    currentContext = later; poll.resolve({ FolderOpen: opened }); await route;
    expect(sender).toHaveBeenCalledWith({ Execute: { id: "hotlist.go", args: bindingArgs, binding_chord: chord } });
    expect(queryMock.mock.calls.some(([request]) => typeof request === "object" && "FolderContext" in request)).toBe(false);
  });
  it("retains the pending attempt and intent for connection options until actual completion", async () => {
    const progress = vi.fn(); const h = harness({ onFolderOpenProgress: progress });
    const route = h.press(); await settle(); await vi.runOnlyPendingTimersAsync();
    expect(progress).toHaveBeenCalledWith(pending, { id: favoriteId });
    expect(h.onExecuted).not.toHaveBeenCalled();
    poll.resolve({ FolderOpen: opened }); await route;
    expect(progress).toHaveBeenCalledWith(opened, { id: favoriteId });
    expect(progress).toHaveBeenLastCalledWith(null, { id: favoriteId });
  });

  for (const refusal of [
    { kind: { FavoriteValidation: { field: "target" } }, reason: "Favorite needs target repair", target: favoriteId, action: "Repair favorite" },
    { kind: "FavoriteNotFound", reason: "Favorite was removed", target: favoriteId, action: "Open Favorites" },
  ] satisfies ApiError[]) it(`retains typed ${typeof refusal.kind === "string" ? refusal.kind : "needs-repair"} and exact ID/capture without executing or opening a fallback picker`, async () => {
    const h = harness(); const route = h.press(); await settle(); await vi.runOnlyPendingTimersAsync();
    currentContext = later;
    poll.resolve({ FolderOpen: { intent: pending.intent, status: "failed", tab: original.source.tab, error: refusal } });
    await route;
    expect(h.onExecuted).not.toHaveBeenCalled(); expect(h.noteExecution).not.toHaveBeenCalled();
    expect(h.onNeedsHotlist).not.toHaveBeenCalled(); expect(h.onNeedsName).not.toHaveBeenCalled(); expect(h.onUnbound).not.toHaveBeenCalled();
    expect(h.onFailed).toHaveBeenCalledTimes(1);
    const failure = h.onFailed.mock.calls[0]!;
    expect(failure[0]).toContain(chord);
    const typed = failure.find(value => value instanceof CoreError);
    expect(typed).toBeInstanceOf(CoreError); expect((typed as CoreError).api).toEqual(refusal);
    expect(failure).toEqual(expect.arrayContaining([{ id: favoriteId }]));
    expect(sender.mock.calls.filter(([command]) => typeof command === "object" && "Execute" in command && command.Execute.id === "hotlist.go"))
      .toEqual([[{ Execute: { id: "hotlist.go", args: { id: favoriteId }, binding_chord: chord } }]]);
  });
});
