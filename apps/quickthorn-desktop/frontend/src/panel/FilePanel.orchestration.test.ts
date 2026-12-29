import { describe, expect, it } from "vitest";
import { CoreCommandGateway } from "../coreCommandGateway";
import type { Command, PaneChromeSnapshot, Query, QueryResult, SortKey, WindowResult, WorkspaceSnapshot } from "../generated/api";
import { createFilePanelSortOrchestrator, type PanelProjection } from "./filePanelSortOrchestrator";
import { paneSortHeaders } from "./sortHeaders";

const request = { offset: 4, len: 20 };
const workspace = (tab = 3): WorkspaceSnapshot => ({ active_side: "left", left: { side: "left", active_tab: tab, tabs: [] }, right: { side: "right", active_tab: 4, tabs: [] } }) as WorkspaceSnapshot;
const chrome = (key: SortKey): PaneChromeSnapshot => ({ breadcrumbs: [], path: "/fixture", provider_kind: "Virtual", provider_label: "Fixture", sort_key: key, sort_direction: "Asc" });
const windowResult = (names: string[], total = names.length): WindowResult => ({ complete: true, cursor_index: 0, enumeration_phase: "Complete", generation: 1, listing_error: null, total, rows: names.map((name) => ({ name, size: 1, modified_unix_ms: 0, is_dir: false, is_symlink: false, is_hidden: false, selected: false })) });

function projectionQuery(state: { key: SortKey; names: string[] }, seen: Query[]) {
  return async (query: Query): Promise<QueryResult> => {
    seen.push(query);
    return typeof query !== "string" && "PaneChrome" in query ? { PaneChrome: chrome(state.key) } : { Window: windowResult(state.names) };
  };
}

describe("FilePanel production sort orchestrator", () => {
  it("flows Size and Modified through the gateway and publishes exact header plus rows", async () => {
    const state = { key: "Name" as SortKey, names: ["alpha", "zeta"] };
    const seenQueries: Query[] = [];
    const seenCommands: Command[] = [];
    const gateway = new CoreCommandGateway(async (command) => {
      seenCommands.push(command);
      if (typeof command !== "string" && "Execute" in command && command.Execute.id === "view.sort") {
        state.key = command.Execute.args?.key as SortKey;
        state.names = state.key === "Size" ? ["large", "small"] : ["new", "old"];
      }
      return null;
    });
    let published: PanelProjection | undefined;
    const failures: string[] = [];
    const orchestrator = createFilePanelSortOrchestrator({
      queryCore: projectionQuery(state, seenQueries), commandGateway: gateway,
      pane: () => "left", tab: () => 3, refreshWorkspace: async () => workspace(),
      publish: (projection) => { published = projection; }, fail: (message) => failures.push(message),
    });

    await orchestrator.activate("Size", request);
    expect(paneSortHeaders(published!.chrome).find((header) => header.pressed)?.key).toBe("Size");
    expect(published!.window.rows.map((row) => row.name)).toEqual(["large", "small"]);
    await orchestrator.activate("Mtime", request);
    expect(paneSortHeaders(published!.chrome).find((header) => header.pressed)?.key).toBe("Mtime");
    expect(published!.window.rows.map((row) => row.name)).toEqual(["new", "old"]);
    expect(seenCommands.filter((command) => typeof command !== "string" && "Execute" in command && command.Execute.id === "view.sort")).toEqual([
      { Execute: { id: "view.sort", args: { key: "Size" } } },
      { Execute: { id: "view.sort", args: { key: "Mtime" } } },
    ]);
    expect(seenQueries).toEqual([
      { PaneChrome: { tab: 3 } }, { ListWindow: { tab: 3, offset: 4, len: 20 } },
      { PaneChrome: { tab: 3 } }, { ListWindow: { tab: 3, offset: 4, len: 20 } },
    ]);
    expect(failures).toEqual([]);
  });

  it("rejects an older sequence and a projection for a changed tab", async () => {
    let currentTab = 3;
    const batches: Array<{ resolveChrome: (value: QueryResult) => void; resolveWindow: (value: QueryResult) => void }> = [];
    let batch = -1;
    const queryCore = (query: Query): Promise<QueryResult> => {
      if (typeof query !== "string" && "PaneChrome" in query) {
        batch += 1;
        let resolveChrome!: (value: QueryResult) => void;
        let resolveWindow: (value: QueryResult) => void = () => undefined;
        const chromePromise = new Promise<QueryResult>((resolve) => { resolveChrome = resolve; });
        batches.push({ resolveChrome, resolveWindow });
        return chromePromise;
      }
      return new Promise<QueryResult>((resolve) => { batches[batch]!.resolveWindow = resolve; });
    };
    const publications: PanelProjection[] = [];
    const orchestrator = createFilePanelSortOrchestrator({
      queryCore, commandGateway: new CoreCommandGateway(async () => null), pane: () => "left",
      tab: () => currentTab, refreshWorkspace: async () => workspace(currentTab),
      publish: (projection) => publications.push(projection), fail: () => undefined,
    });
    const first = orchestrator.fetch(request);
    const second = orchestrator.fetch(request);
    batches[1]!.resolveChrome({ PaneChrome: chrome("Size") });
    batches[1]!.resolveWindow({ Window: windowResult(["newest"]) });
    await second;
    batches[0]!.resolveChrome({ PaneChrome: chrome("Name") });
    batches[0]!.resolveWindow({ Window: windowResult(["stale"]) });
    await first;
    expect(publications.map((item) => item.window.rows[0]?.name)).toEqual(["newest"]);

    const changedTab = orchestrator.fetch(request);
    currentTab = 9;
    batches[2]!.resolveChrome({ PaneChrome: chrome("Mtime") });
    batches[2]!.resolveWindow({ Window: windowResult(["wrong-tab"]) });
    await changedTab;
    expect(publications.map((item) => item.window.rows[0]?.name)).toEqual(["newest"]);

    let rejectChangedTab!: (error: Error) => void;
    const pendingFailure = new Promise<QueryResult>((_resolve, reject) => { rejectChangedTab = reject; });
    const staleFailures: string[] = [];
    const rejecting = createFilePanelSortOrchestrator({
      queryCore: () => pendingFailure,
      commandGateway: new CoreCommandGateway(async () => null), pane: () => "left", tab: () => currentTab,
      refreshWorkspace: async () => workspace(currentTab), publish: () => undefined,
      fail: (message) => staleFailures.push(message),
    });
    const staleError = rejecting.fetch(request);
    currentTab = 10;
    rejectChangedTab(new Error("wrong-tab failure"));
    await staleError;
    expect(staleFailures).toEqual([]);
  });

  it("surfaces query and gateway failures", async () => {
    const failures: string[] = [];
    const queryFailure = createFilePanelSortOrchestrator({
      queryCore: async () => { throw new Error("projection failed"); },
      commandGateway: new CoreCommandGateway(async () => null), pane: () => "left", tab: () => 3,
      refreshWorkspace: async () => workspace(), publish: () => undefined, fail: (message) => failures.push(message),
    });
    await queryFailure.fetch(request);
    const gatewayFailure = createFilePanelSortOrchestrator({
      queryCore: async () => ({ PaneChrome: chrome("Name") }),
      commandGateway: new CoreCommandGateway(async () => { throw new Error("gateway failed"); }), pane: () => "left", tab: () => 3,
      refreshWorkspace: async () => workspace(), publish: () => undefined, fail: (message) => failures.push(message),
    });
    await gatewayFailure.activate("Size", request);
    expect(failures).toEqual(["projection failed", "gateway failed"]);
  });
  it("echoes typed breadcrumb targets without secrets before exact refetch", async () => {
    const exactTarget = "sftp://me@box.test:22/a/%2F/b";
    const commands: Command[] = [];
    const queries: Query[] = [];
    const gateway = new CoreCommandGateway(async (command) => { commands.push(command); return null; });
    const queryCore = projectionQuery({ key: "Name", names: ["fresh"] }, queries);
    const publications: PanelProjection[] = [];
    const orchestrator = createFilePanelSortOrchestrator({ queryCore, commandGateway: gateway, pane: () => "right", tab: () => 4,
      refreshWorkspace: async () => ({ ...workspace(3), active_side: "right" } as WorkspaceSnapshot),
      publish: (projection) => publications.push(projection), fail: () => undefined });
    await orchestrator.navigate(exactTarget, request);
    expect(commands).toEqual([
      { Execute: { id: "tab.activate", args: { tab: 4 } } }, { Navigate: { path: exactTarget } },
    ]);
    expect(JSON.stringify(commands)).not.toContain("password");
    expect(queries).toEqual([
      { PaneChrome: { tab: 4 } }, { ListWindow: { tab: 4, offset: 4, len: 20 } },
    ]);
    expect(publications).toHaveLength(1);
  });

  it("uses exactly one ListWindow query for every repeated production window fetch", async () => {
    const queries: Query[] = [];
    const currentChrome = chrome("Name");
    const queryCore = async (value: Query): Promise<QueryResult> => {
      queries.push(value);
      if (typeof value !== "string" && "ListWindow" in value) return { Window: windowResult(["row"], 1000) };
      throw new Error("hot path issued a non-window query");
    };
    const failures: string[] = [];
    const orchestrator = createFilePanelSortOrchestrator({
      queryCore, commandGateway: new CoreCommandGateway(async () => null), pane: () => "left", tab: () => 3,
      chrome: () => currentChrome, refreshWorkspace: async () => workspace(), publish: () => undefined,
      fail: (message) => failures.push(message),
    });
    await orchestrator.fetchWindow({ offset: 0, len: 20 });
    await orchestrator.fetchWindow({ offset: 20, len: 20 });
    await orchestrator.fetchWindow({ offset: 40, len: 20 });
    expect(queries).toEqual([
      { ListWindow: { tab: 3, offset: 0, len: 20 } },
      { ListWindow: { tab: 3, offset: 20, len: 20 } },
      { ListWindow: { tab: 3, offset: 40, len: 20 } },
    ]);
    expect(failures).toEqual([]);
  });

});
