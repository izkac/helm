import { describe, expect, it } from "vitest";

import { CoreCommandGateway, type AddressedRefresh, type TransferIntent } from "./coreCommandGateway";
import type { Command, PaneSide, QueryResult, WorkspaceSnapshot } from "./generated/api";

it("preserves the supplied binding origin through the serialized gateway", async () => {
  const sent: Command[] = [];
  const gateway = new CoreCommandGateway(async command => { sent.push(command); return null; });
  await gateway.execute("hotlist.go", { id: "saved" }, "Ctrl+K, Alt+J");
  await gateway.execute("hotlist.go", { id: "saved" });
  expect(sent).toEqual([
    { Execute: { id: "hotlist.go", args: { id: "saved" }, binding_chord: "Ctrl+K, Alt+J" } },
    { Execute: { id: "hotlist.go", args: { id: "saved" } } },
  ]);
});

it("serializes Undo open behind the pair activation that created its receipt", async () => {
  const sent: Command[] = [];
  const opening = deferredReply();
  const gateway = new CoreCommandGateway(async command => {
    sent.push(command);
    if (typeof command !== "string" && "Execute" in command && command.Execute.id === "hotlist.go") return opening.promise;
    return { UndoOpen: { focus: "left", reactivated: [], tabs: [{ pane: "left", tab: 9, outcome: "closed" }] } };
  });
  const context = { source: { pane: "right" as const, tab: 17, route_generation: 3 }, other: { pane: "left" as const, tab: 2, route_generation: 8 } };
  const go = gateway.execute("hotlist.go", { id: "pair-a", context, pair_mode: "current_tabs", swap: true });
  const undo = gateway.execute("hotlist.undo_open");
  await Promise.resolve(); await Promise.resolve();
  expect(sent).toEqual([{ Execute: { id: "hotlist.go", args: { id: "pair-a", context, pair_mode: "current_tabs", swap: true } } }]);
  opening.resolve({ PairOpen: { id: "pair-a", mode: "current_tabs", swapped: true, undo_available: true,
    left: { pane: "right", outcome: { kind: "opened", tab: 9 } }, right: { pane: "left", outcome: { kind: "opened", tab: 10 } } } });
  await go;
  const undone = await undo;
  expect(sent.at(-1)).toEqual({ Execute: { id: "hotlist.undo_open" } });
  expect(sent).toHaveLength(2);
  expect(undone).toEqual({ UndoOpen: { focus: "left", reactivated: [], tabs: [{ pane: "left", tab: 9, outcome: "closed" }] } });
});
function deferredReply() {
  let resolve!: (value: QueryResult) => void;
  const promise = new Promise<QueryResult>(yes => { resolve = yes; });
  return { promise, resolve };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

type TabState = { owner: PaneSide; path: string; sort: string; filter: string };
class RedirectingWorkspace {
  activeSide: PaneSide = "left";
  readonly active: Record<PaneSide, number> = { left: 12, right: 21 };
  readonly panes: Record<PaneSide, number[]> = { left: [11, 12], right: [21, 22] };
  readonly tabs = new Map<number, TabState>([
    [11, { owner: "left", path: "/left/target/child", sort: "Name", filter: "" }],
    [12, { owner: "left", path: "/left/current/child", sort: "Name", filter: "" }],
    [21, { owner: "right", path: "/right/current/child", sort: "Name", filter: "" }],
    [22, { owner: "right", path: "/right/other/child", sort: "Name", filter: "" }],
  ]);
  readonly trace: string[] = [];
  failMutation = false;

  readonly send = async (command: Command) => {
    this.trace.push(commandName(command));
    if (this.failMutation && typeof command !== "string" && ("SetSort" in command || "SetFilter" in command)) {
      this.failMutation = false;
      throw new Error("mutation failed");
    }
    if (typeof command === "string") return null;
    if ("Execute" in command) {
      const { id, args } = command.Execute;
      if (id === "tab.activate") this.activate(Number(args?.tab));
      if (id === "tab.close") this.close(Number(args?.tab));
      if (id === "panel.switch") this.activeSide = this.activeSide === "left" ? "right" : "left";
      if (id === "nav.parent") this.current().path = parent(this.current().path);
    } else if ("Navigate" in command) {
      this.current().path = command.Navigate.path;
    } else if ("SetSort" in command) {
      this.current().sort = command.SetSort.key;
    } else if ("SetFilter" in command) {
      this.current().filter = command.SetFilter.pattern;
    }
    return null;
  };

  activate(tab: number): void {
    const state = this.tabs.get(tab);
    if (state === undefined) return;
    this.active[state.owner] = tab;
    this.activeSide = state.owner;
  }
  close(tab: number): void {
    const state = this.tabs.get(tab);
    if (state === undefined) return;
    const pane = this.panes[state.owner];
    const index = pane.indexOf(tab);
    if (index < 0) return;
    pane.splice(index, 1);
    this.tabs.delete(tab);
    if (this.active[state.owner] === tab) this.active[state.owner] = pane[Math.min(index, pane.length - 1)]!;
  }
  current(): TabState { return this.tabs.get(this.active[this.activeSide])!; }
  workspace(): WorkspaceSnapshot {
    const panel = (side: PaneSide) => ({
      side,
      active_tab: this.active[side],
      tabs: this.panes[side].map((tab) => {
        const state = this.tabs.get(tab)!;
        return { tab, path: state.path, sort_key: state.sort, sort_direction: "Asc", total: 0 };
      }),
    });
    return { active_side: this.activeSide, left: panel("left"), right: panel("right") } as WorkspaceSnapshot;
  }
  refetch(pane: PaneSide): AddressedRefresh<string, string> {
    const tab = this.active[pane];
    this.trace.push(`refetch:${pane}:${tab}`);
    return { tab, chrome: `chrome:${tab}`, window: `window:${tab}` };
  }
  state() {
    return {
      activeSide: this.activeSide,
      active: { ...this.active },
      panes: { left: [...this.panes.left], right: [...this.panes.right] },
      tabs: Object.fromEntries([...this.tabs].map(([tab, value]) => [tab, { ...value }])),
    };
  }
}

function parent(path: string): string { return path.slice(0, path.lastIndexOf("/")) || "/"; }
function commandName(command: Command): string {
  if (typeof command === "string") return command;
  if ("Execute" in command) return `${command.Execute.id}:${JSON.stringify(command.Execute.args ?? null)}`;
  if ("SetFilter" in command) return `SetFilter:${command.SetFilter.pattern ?? ""}`;
  if ("SetSort" in command) return `SetSort:${command.SetSort.key}`;
  if ("Navigate" in command) return `Navigate:${command.Navigate.path}`;
  return Object.keys(command)[0] ?? "unknown";
}
function mutation(kind: "sort" | "filter"): Command {
  return kind === "sort" ? { SetSort: { key: "Size", direction: "Asc" } } : { SetFilter: { pattern: "needle" } };
}
function addressed(core: RedirectingWorkspace, gateway: CoreCommandGateway, pane: PaneSide, tab: number, change: Command, options: {
  refreshWorkspace?: () => Promise<WorkspaceSnapshot>;
  refetch?: () => Promise<AddressedRefresh<string, string>>;
  published?: string[];
} = {}) {
  const published = options.published ?? [];
  return gateway.addressed({
    pane, tab, mutation: change,
    refreshWorkspace: options.refreshWorkspace ?? (async () => core.workspace()),
    refetch: options.refetch ?? (async () => core.refetch(pane)),
    publish: (result) => published.push(result.window),
  });
}

type Order = "addressed-first" | "standalone-first";
const contextChangers = ["standalone tab.activate", "active tab.close", "panel.switch", "Navigate/location/overlay", "keyboard/palette"] as const;
function standalone(label: typeof contextChangers[number], order: Order): Command {
  if (label === "standalone tab.activate") return { Execute: { id: "tab.activate", args: { tab: 22 } } };
  if (label === "active tab.close") return { Execute: { id: "tab.close", args: { tab: order === "addressed-first" ? 11 : 12 } } };
  if (label === "panel.switch") return { Execute: { id: "panel.switch" } };
  if (label === "Navigate/location/overlay") return { Navigate: { path: "/elsewhere" } };
  return { Execute: { id: "nav.parent" } };
}

const overlaps = contextChangers.flatMap((label) => (["sort", "filter"] as const).flatMap((kind) =>
  (["addressed-first", "standalone-first"] as const).map((order) => [label, kind, order] as const)));

describe("CoreCommandGateway redirecting domain exclusion", () => {
  it("counts issued commands and waits through work queued before idle", async () => {
    const firstGate = deferred<void>();
    const secondGate = deferred<void>();
    let calls = 0;
    const gateway = new CoreCommandGateway(async () => {
      calls += 1;
      await (calls === 1 ? firstGate.promise : secondGate.promise);
      return null;
    });
    const observable = gateway as unknown as {
      readonly issuedCommandCount: number;
      awaitIdle: () => Promise<void>;
    };

    expect(observable.issuedCommandCount).toBe(0);
    const first = gateway.execute("panel.switch");
    await Promise.resolve();
    expect(observable.issuedCommandCount).toBe(1);
    const idle = observable.awaitIdle();
    const second = gateway.execute("nav.parent");
    let idleResolved = false;
    void idle.then(() => { idleResolved = true; });

    firstGate.resolve();
    await first;
    await Promise.resolve();
    expect(observable.issuedCommandCount).toBe(2);
    expect(idleResolved).toBe(false);

    secondGate.resolve();
    await expect(Promise.all([second, idle])).resolves.toEqual([null, undefined]);
    expect(observable.issuedCommandCount).toBe(2);
  });

  it.each(overlaps)("serializes %s with addressed %s in %s order", async (label, kind, order) => {
    const core = new RedirectingWorkspace();
    const gate = deferred<void>();
    const gateway = new CoreCommandGateway(async (command) => {
      const result = await core.send(command);
      if (order === "standalone-first" && core.trace.length === 1) await gate.promise;
      return result;
    });
    const published: string[] = [];
    const otherCommand = standalone(label, order);
    let first: Promise<unknown>;
    let second: Promise<unknown>;
    if (order === "addressed-first") {
      first = addressed(core, gateway, "left", 11, mutation(kind), { published });
      second = gateway.dispatch(otherCommand);
    } else {
      first = gateway.dispatch(otherCommand);
      second = addressed(core, gateway, "left", 11, mutation(kind), { published });
      await Promise.resolve();
      expect(core.trace).toEqual([commandName(otherCommand)]);
      gate.resolve();
    }
    await Promise.all([first, second]);

    const mutationTrace = kind === "sort" ? "SetSort:Size" : "SetFilter:needle";
    expect(core.trace).toEqual(order === "addressed-first"
      ? ['tab.activate:{"tab":11}', mutationTrace, "refetch:left:11", commandName(otherCommand)]
      : [commandName(otherCommand), 'tab.activate:{"tab":11}', mutationTrace, "refetch:left:11"]);
    expect(published).toEqual(["window:11"]);
    const state = core.state();
    if (!(label === "active tab.close" && order === "addressed-first")) {
      const targetPath = label === "Navigate/location/overlay" && order === "addressed-first" ? "/elsewhere"
        : label === "keyboard/palette" && order === "addressed-first" ? "/left/target"
          : "/left/target/child";
      expect(state.tabs[11]).toEqual({
        owner: "left", path: targetPath,
        sort: kind === "sort" ? "Size" : "Name",
        filter: kind === "filter" ? "needle" : "",
      });
    }
    if (!(label === "active tab.close" && order === "standalone-first")) {
      const currentPath = label === "Navigate/location/overlay" && order === "standalone-first" ? "/elsewhere"
        : label === "keyboard/palette" && order === "standalone-first" ? "/left/current"
          : "/left/current/child";
      expect(state.tabs[12]).toEqual({ owner: "left", path: currentPath, sort: "Name", filter: "" });
    }
    expect(state.tabs[21]).toEqual({ owner: "right", path: "/right/current/child", sort: "Name", filter: "" });
    expect(state.tabs[22]).toEqual({ owner: "right", path: "/right/other/child", sort: "Name", filter: "" });
    expect(state.panes.right).toEqual([21, 22]);

    if (label === "standalone tab.activate") {
      expect({ activeSide: state.activeSide, active: state.active }).toEqual(order === "addressed-first"
        ? { activeSide: "right", active: { left: 11, right: 22 } }
        : { activeSide: "left", active: { left: 11, right: 22 } });
      expect(state.panes.left).toEqual([11, 12]);
    } else if (label === "active tab.close") {
      expect({ activeSide: state.activeSide, active: state.active, panes: state.panes.left }).toEqual(order === "addressed-first"
        ? { activeSide: "left", active: { left: 12, right: 21 }, panes: [12] }
        : { activeSide: "left", active: { left: 11, right: 21 }, panes: [11] });
      expect(state.tabs[order === "addressed-first" ? 11 : 12]).toBeUndefined();
    } else if (label === "panel.switch") {
      expect({ activeSide: state.activeSide, active: state.active, panes: state.panes.left }).toEqual(order === "addressed-first"
        ? { activeSide: "right", active: { left: 11, right: 21 }, panes: [11, 12] }
        : { activeSide: "left", active: { left: 11, right: 21 }, panes: [11, 12] });
    } else if (label === "Navigate/location/overlay") {
      expect(state.tabs[order === "addressed-first" ? 11 : 12]?.path).toBe("/elsewhere");
      expect({ activeSide: state.activeSide, active: state.active, panes: state.panes.left }).toEqual({ activeSide: "left", active: { left: 11, right: 21 }, panes: [11, 12] });
    } else {
      expect(state.tabs[order === "addressed-first" ? 11 : 12]?.path).toBe(order === "addressed-first" ? "/left/target" : "/left/current");
      expect({ activeSide: state.activeSide, active: state.active, panes: state.panes.left }).toEqual({ activeSide: "left", active: { left: 11, right: 21 }, panes: [11, 12] });
    }
  });

  it("lands two addressed intents for globally owned tabs in different panes", async () => {
    const core = new RedirectingWorkspace();
    const gateway = new CoreCommandGateway(core.send);
    const published: string[] = [];
    const left = addressed(core, gateway, "left", 11, { SetSort: { key: "Size", direction: "Asc" } }, { published });
    const right = addressed(core, gateway, "right", 22, { SetFilter: { pattern: "right" } }, { published });
    await expect(Promise.all([left, right])).resolves.toEqual(["published", "published"]);
    expect(core.trace).toEqual([
      'tab.activate:{"tab":11}', "SetSort:Size", "refetch:left:11",
      'tab.activate:{"tab":22}', "SetFilter:right", "refetch:right:22",
    ]);
    expect(published).toEqual(["window:11", "window:22"]);
    expect(core.state()).toMatchObject({
      activeSide: "right", active: { left: 11, right: 22 }, panes: { left: [11, 12], right: [21, 22] },
      tabs: { 11: { sort: "Size", filter: "" }, 22: { sort: "Name", filter: "right" } },
    });
  });

  it.each([
    ["wrong pane", (core: RedirectingWorkspace) => ({ ...core.workspace(), active_side: "right" as const })],
    ["wrong tab", (core: RedirectingWorkspace) => {
      const value = core.workspace();
      return { ...value, left: { ...value.left, active_tab: 12 } };
    }],
  ])("excludes mutation when activation confirms the %s", async (_label, snapshot) => {
    const core = new RedirectingWorkspace();
    const gateway = new CoreCommandGateway(core.send);
    const outcome = await addressed(core, gateway, "left", 11, mutation("sort"), { refreshWorkspace: async () => snapshot(core) });
    expect(outcome).toBe("stale");
    expect(core.trace).toEqual(['tab.activate:{"tab":11}']);
    expect(core.tabs.get(11)).toEqual({ owner: "left", path: "/left/target/child", sort: "Name", filter: "" });
  });

  it("retains a landed mutation but suppresses publish when superseded during refetch", async () => {
    const core = new RedirectingWorkspace();
    const gateway = new CoreCommandGateway(core.send);
    const pending = deferred<AddressedRefresh<string, string>>();
    const secondConfirmation = deferred<WorkspaceSnapshot>();
    const published: string[] = [];
    const first = addressed(core, gateway, "left", 11, { SetFilter: { pattern: "old" } }, { refetch: () => pending.promise, published });
    while (!core.trace.includes("SetFilter:old")) await Promise.resolve();
    const second = addressed(core, gateway, "left", 11, { SetFilter: { pattern: "new" } }, { refreshWorkspace: () => secondConfirmation.promise, published });
    pending.resolve({ tab: 11, chrome: "old", window: "old" });
    await expect(first).resolves.toBe("superseded");
    expect(core.tabs.get(11)?.filter).toBe("old");
    secondConfirmation.resolve(core.workspace());
    await expect(second).resolves.toBe("published");
    expect(core.trace).toEqual([
      'tab.activate:{"tab":11}', "SetFilter:old",
      'tab.activate:{"tab":11}', "SetFilter:new", "refetch:left:11",
    ]);
    expect(core.tabs.get(11)?.filter).toBe("new");
    expect(published).toEqual(["window:11"]);
  });

  it("does not let a different-pane token supersede an intent during refetch", async () => {
    const core = new RedirectingWorkspace();
    const gateway = new CoreCommandGateway(core.send);
    const pending = deferred<AddressedRefresh<string, string>>();
    const published: string[] = [];
    const left = addressed(core, gateway, "left", 11, mutation("sort"), { refetch: () => pending.promise, published });
    while (!core.trace.includes("SetSort:Size")) await Promise.resolve();
    const right = addressed(core, gateway, "right", 22, { SetFilter: { pattern: "right" } }, { published });
    pending.resolve({ tab: 11, chrome: "left", window: "left" });
    await expect(left).resolves.toBe("published");
    await expect(right).resolves.toBe("published");
    expect(published).toEqual(["left", "window:22"]);
    expect(core.state()).toMatchObject({ tabs: { 11: { sort: "Size" }, 22: { filter: "right" } } });
  });

  it.each(["mutation", "refetch"] as const)("recovers the global queue after %s rejection", async (failure) => {
    const core = new RedirectingWorkspace();
    const gateway = new CoreCommandGateway(core.send);
    if (failure === "mutation") core.failMutation = true;
    const first = addressed(core, gateway, "left", 11, mutation("sort"), {
      refetch: failure === "refetch" ? async () => { throw new Error("refetch failed"); } : undefined,
    });
    const next = gateway.dispatch({ Execute: { id: "tab.activate", args: { tab: 22 } } });
    await expect(first).rejects.toThrow(`${failure} failed`);
    await expect(next).resolves.toBeNull();
    expect(core.trace).toEqual(failure === "mutation"
      ? ['tab.activate:{"tab":11}', "SetSort:Size", 'tab.activate:{"tab":22}']
      : ['tab.activate:{"tab":11}', "SetSort:Size", 'tab.activate:{"tab":22}']);
    expect(core.tabs.get(11)?.sort).toBe(failure === "mutation" ? "Name" : "Size");
    expect(core.state()).toMatchObject({ activeSide: "right", active: { left: 11, right: 22 } });
  });
});

function transfer(core: RedirectingWorkspace, gateway: CoreCommandGateway, overrides: Partial<TransferIntent> = {}) {
  core.active.left = 11;
  return gateway.transfer({
    sourcePane: "left",
    sourceTab: 11,
    sourceIndex: 7,
    sourceGeneration: 313,
    destinationPane: "right",
    destinationTab: 21,
    effect: "copy",
    refreshWorkspace: async () => core.workspace(),
    ...overrides,
  });
}

describe("CoreCommandGateway drag transfer", () => {
  it("activates and confirms both captured tabs before placing the cursor and copying", async () => {
    const core = new RedirectingWorkspace();
    const gateway = new CoreCommandGateway(core.send);
    let refreshes = 0;

    await expect(transfer(core, gateway, {
      refreshWorkspace: async () => {
        refreshes += 1;
        return core.workspace();
      },
    })).resolves.toBe("executed");
    expect(refreshes).toBe(2);
    expect(core.trace).toEqual([
      'tab.activate:{"tab":11}',
      'cursor.to:{"index":7,"generation":313}',
      "file.copy:null",
    ]);
    expect(core.workspace()).toMatchObject({
      active_side: "left",
      left: { active_tab: 11 },
      right: { active_tab: 21 },
    });
  });

  it("uses the file.move entry point for a move drop", async () => {
    const core = new RedirectingWorkspace();
    const gateway = new CoreCommandGateway(core.send);

    await expect(transfer(core, gateway, { effect: "move" })).resolves.toBe("executed");
    expect(core.trace).toEqual([
      'tab.activate:{"tab":11}',
      'cursor.to:{"index":7,"generation":313}',
      "file.move:null",
    ]);
  });

  it.each(["source", "destination"] as const)("refuses a stale %s tab identity", async (stalePane) => {
    const core = new RedirectingWorkspace();
    const gateway = new CoreCommandGateway(core.send);
    const refreshWorkspace = async () => {
      const value = core.workspace();
      return stalePane === "source"
        ? { ...value, left: { ...value.left, active_tab: 12 } }
        : { ...value, right: { ...value.right, active_tab: 22 } };
    };

    await expect(transfer(core, gateway, { refreshWorkspace })).resolves.toBe("stale");
    expect(core.trace).toEqual([]);

    await expect(gateway.execute("panel.switch")).resolves.toBeNull();
    expect(core.trace).toEqual(["panel.switch:null"]);
  });

  it("does not resurrect a source tab changed by an earlier queued command", async () => {
    const core = new RedirectingWorkspace();
    core.active.left = 11;
    const gateway = new CoreCommandGateway(core.send);
    let refreshes = 0;

    const tabChange = gateway.execute("tab.activate", { tab: 12 });
    const stale = transfer(core, gateway, {
      refreshWorkspace: async () => {
        refreshes += 1;
        return core.workspace();
      },
    });

    await expect(tabChange).resolves.toBeNull();
    await expect(stale).resolves.toBe("stale");
    expect(refreshes).toBe(1);
    expect(core.trace).toEqual(['tab.activate:{"tab":12}']);
    expect(core.active.left).toBe(12);
  });

  it.each(["active side", "source", "destination"] as const)(
    "refuses a changed %s after source activation",
    async (changed) => {
      const core = new RedirectingWorkspace();
      const gateway = new CoreCommandGateway(core.send);
      let refreshes = 0;
      const refreshWorkspace = async () => {
        const value = core.workspace();
        refreshes += 1;
        if (refreshes === 1) return value;
        if (changed === "active side") return { ...value, active_side: "right" as const };
        if (changed === "source") return { ...value, left: { ...value.left, active_tab: 12 } };
        return { ...value, right: { ...value.right, active_tab: 22 } };
      };

      await expect(transfer(core, gateway, { refreshWorkspace })).resolves.toBe("stale");
      expect(refreshes).toBe(2);
      expect(core.trace).toEqual(['tab.activate:{"tab":11}']);

      await expect(gateway.execute("panel.switch")).resolves.toBeNull();
      expect(core.trace).toEqual(['tab.activate:{"tab":11}', "panel.switch:null"]);
    },
  );

  it("does not let a standalone command interleave with the transfer unit", async () => {
    const core = new RedirectingWorkspace();
    const cursorLanded = deferred<void>();
    const releaseCursor = deferred<void>();
    const gateway = new CoreCommandGateway(async (command) => {
      const result = await core.send(command);
      if (commandName(command) === 'cursor.to:{"index":7,"generation":313}') {
        cursorLanded.resolve();
        await releaseCursor.promise;
      }
      return result;
    });

    const moving = transfer(core, gateway, { effect: "move" });
    await cursorLanded.promise;
    const standaloneCommand = gateway.execute("panel.switch");
    await Promise.resolve();
    expect(core.trace).toEqual(['tab.activate:{"tab":11}', 'cursor.to:{"index":7,"generation":313}']);

    releaseCursor.resolve();
    await expect(Promise.all([moving, standaloneCommand])).resolves.toEqual(["executed", null]);
    expect(core.trace).toEqual([
      'tab.activate:{"tab":11}',
      'cursor.to:{"index":7,"generation":313}',
      "file.move:null",
      "panel.switch:null",
    ]);
  });

  it.each(["cursor", "job"] as const)("recovers after a %s command failure", async (failure) => {
    const core = new RedirectingWorkspace();
    const gateway = new CoreCommandGateway(async (command) => {
      const name = commandName(command);
      core.trace.push(name);
      if (failure === "cursor" && name.startsWith("cursor.to:")) throw new Error("cursor failed");
      if (failure === "job" && name === "file.copy:null") throw new Error("job failed");
      if (name === "panel.switch:null") core.activeSide = "right";
      if (name.startsWith("tab.activate:")) core.activate(11);
      return null;
    });

    const failed = transfer(core, gateway);
    const next = gateway.execute("panel.switch");
    await expect(failed).rejects.toThrow(`${failure} failed`);
    await expect(next).resolves.toBeNull();
    expect(core.trace.at(-1)).toBe("panel.switch:null");
    if (failure === "cursor") expect(core.trace).not.toContain("file.copy:null");
  });

  it("submits no job when core refuses a stale rendered generation", async () => {
    const core = new RedirectingWorkspace();
    const currentGeneration = 314;
    const gateway = new CoreCommandGateway(async (command) => {
      const name = commandName(command);
      core.trace.push(name);
      if (name.startsWith("tab.activate:")) core.activate(11);
      if (typeof command !== "string" && "Execute" in command && command.Execute.id === "cursor.to") {
        if (command.Execute.args?.generation !== currentGeneration) {
          throw new Error("listing generation changed");
        }
      }
      return null;
    });

    const stale = transfer(core, gateway);
    const next = gateway.execute("panel.switch");
    await expect(stale).rejects.toThrow("listing generation changed");
    await expect(next).resolves.toBeNull();
    expect(core.trace).toEqual([
      'tab.activate:{"tab":11}',
      'cursor.to:{"index":7,"generation":313}',
      "panel.switch:null",
    ]);
  });
});

it("refuses to apply the same digest after another scan replaces its session", async () => {
  let session = 12;
  const digest = "same filesystem facts";
  const sent: Command[] = [];
  const gateway = new CoreCommandGateway(async command => {
    sent.push(command);
    session += 1;
    return null;
  }, async () => ({
    SyncWindow: {
      session, left: "/left", right: "/right", status: "ready", observed_entries: [1, 0],
      bytes_read: [0, 0], unreadable: 0, total_rows: 1, counts: { all: 1, different: 1, issues: 0 }, offset: 0, rows: [],
      plan_status: "previewed", completed_jobs: 0,
      preview: { plan_digest: digest, copy_count: 1, overwrite_count: 0, delete_count: 0,
        create_directories: 0, known_bytes: 4, skipped_unreadable: 0, deletions_blocked: false },
    },
  }));
  const restart = gateway.execute("sync.start");
  await expect(gateway.applyReviewedSync(12, digest)).rejects.toThrow("comparison changed");
  await restart;
  expect(sent).toEqual([{ Execute: { id: "sync.start" } }]);
  await gateway.applyReviewedSync(session, digest);
  expect(sent.at(-1)).toEqual({ Execute: { id: "sync.apply", args: { plan_digest: digest } } });
});
it("validates the confirmed dock folder after earlier queued changes", async () => {
  const core = new RedirectingWorkspace();
  const gateway = new CoreCommandGateway(core.send, async request => {
    expect(request).toBe("Workspace");
    return { Workspace: core.workspace() };
  });
  const scope = { pane: "left" as const, tab: 12, folder: "/left/current/child" };
  const submit = { CmdlineSubmit: { pane: scope.pane, line: "rm -rf build", confirmed: true } };
  const navigation = gateway.execute("nav.parent");
  await expect(gateway.dispatchDock(scope, submit, () => true)).rejects.toThrow("The active folder changed");
  await navigation;
  expect(core.trace).toEqual(["nav.parent:null"]);
});

it("notifies keymap invalidation listener for keymap and folder-tree mutations only", async () => {
  const gateway = new CoreCommandGateway(async () => null);
  let invalidations = 0;
  gateway.setKeymapInvalidationListener(() => { invalidations += 1; });

  await gateway.execute("file.activate");
  await gateway.execute("nav.parent");
  expect(invalidations).toBe(0);

  await gateway.dispatch({ RebindKey: { chord: "F9", command: "nav.parent" } });
  expect(invalidations).toBeGreaterThan(0);

  const afterRebind = invalidations;
  await gateway.dispatch({ ResetKeymap: {} });
  expect(invalidations).toBeGreaterThan(afterRebind);

  const afterReset = invalidations;
  await gateway.dispatch({ UpdateSettings: { theme: "dark" } });
  expect(invalidations).toBeGreaterThan(afterReset);

  const afterSettings = invalidations;
  await gateway.execute("tree.focus");
  expect(invalidations).toBeGreaterThan(afterSettings);
});
