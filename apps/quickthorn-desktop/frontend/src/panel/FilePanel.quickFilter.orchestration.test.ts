import { describe, expect, it } from "vitest";
import { CoreCommandGateway } from "../coreCommandGateway";
import type { Command, PaneChromeSnapshot, PaneSide, Query, QueryResult, WindowResult, WorkspaceSnapshot } from "../generated/api";
import { createFilePanelSortOrchestrator, type PanelProjection } from "./filePanelSortOrchestrator";

const request = { offset: 4, len: 20 };
const workspace = (side: PaneSide, tab: number): WorkspaceSnapshot => ({ active_side: side, left: { side: "left", active_tab: side === "left" ? tab : 3, tabs: [] }, right: { side: "right", active_tab: side === "right" ? tab : 4, tabs: [] } }) as WorkspaceSnapshot;
const chrome = (filter: string | null): PaneChromeSnapshot => ({ breadcrumbs: [], path: "/fixture", provider_kind: "Virtual", provider_label: "Fixture", sort_key: "Name", sort_direction: "Asc", filter });
const windowResult = (total: number): WindowResult => ({ complete: true, cursor_index: 0, enumeration_phase: "Complete", generation: 1, listing_error: null, total, rows: [] });
function commandName(command: Command): string { if (typeof command === "string") return command; if ("Execute" in command) return command.Execute.id; if ("SetFilter" in command) return `filter:${command.SetFilter.pattern ?? ""}`; return Object.keys(command)[0] ?? "unknown"; }
function queryFor(filter: () => string, seen: Query[]) { return async (value: Query): Promise<QueryResult> => { seen.push(value); return typeof value !== "string" && "PaneChrome" in value ? { PaneChrome: chrome(filter()) } : { Window: windowResult(filter().length) }; }; }

describe("FilePanel production quick-filter orchestration", () => {
  it("refetches a narrowed filter from the first bounded page instead of reusing a stale offset", async () => {
    let committed = "";
    const queries: Query[] = [];
    const publications: PanelProjection[] = [];
    const narrowedRow = { name: "only-match", size: 10, modified_unix_ms: 0, is_dir: false, is_symlink: false, is_hidden: false, selected: false };
    const gateway = new CoreCommandGateway(async (command) => {
      if (typeof command !== "string" && "SetFilter" in command) committed = command.SetFilter.pattern ?? "";
      return null;
    });
    const queryCore = async (value: Query): Promise<QueryResult> => {
      queries.push(value);
      if (typeof value !== "string" && "PaneChrome" in value) return { PaneChrome: chrome(committed) };
      if (typeof value !== "string" && "ListWindow" in value) {
        const rows = value.ListWindow.offset === 0 ? [narrowedRow] : [];
        return { Window: { ...windowResult(narrowedRow.name.length), rows } };
      }
      throw new Error("unexpected query");
    };
    const orchestrator = createFilePanelSortOrchestrator({ queryCore, commandGateway: gateway, pane: () => "left", tab: () => 3, refreshWorkspace: async () => workspace("left", 3), publish: (projection) => publications.push(projection), fail: () => undefined });

    await expect(orchestrator.filter("only", { offset: narrowedRow.name.length, len: 20 })).resolves.toBe("published");

    expect(queries).toContainEqual({ ListWindow: { tab: 3, offset: 0, len: 20 } });
    expect(publications[0]!.window.total).toBeGreaterThan(0);
    expect(publications[0]!.window.rows.map((row) => row.name)).toEqual([narrowedRow.name]);
  });

  it("coalesces rapid same-pane drafts before mutation and publishes only newest exact pair", async () => {
    let committed = ""; const commands: string[] = []; const queries: Query[] = []; const publications: PanelProjection[] = [];
    const gateway = new CoreCommandGateway(async (command) => { commands.push(commandName(command)); if (typeof command !== "string" && "SetFilter" in command) committed = command.SetFilter.pattern ?? ""; return null; });
    const orchestrator = createFilePanelSortOrchestrator({ queryCore: queryFor(() => committed, queries), commandGateway: gateway, pane: () => "left", tab: () => 3, refreshWorkspace: async () => workspace("left", 3), publish: (projection) => publications.push(projection), fail: () => undefined });
    const old = orchestrator.filter("o", request); const newest = orchestrator.filter("only", request);
    await expect(Promise.all([old, newest])).resolves.toEqual(["superseded", "published"]);
    expect(commands).toEqual(["tab.activate", "tab.activate", "filter:only"]);
    expect(queries).toEqual([{ PaneChrome: { tab: 3 } }, { ListWindow: { tab: 3, offset: 0, len: 20 } }]);
    expect(publications).toHaveLength(1); expect(publications[0]!.chrome.filter).toBe("only"); expect(publications[0]!.window.total).toBe(4);
  });

  it.each([["left", "right"], ["right", "left"]] as const)("keeps different panes independent in %s then %s queue order", async (first, second) => {
    const committed: Record<PaneSide, string> = { left: "", right: "" }; let active: PaneSide = "left"; const commands: string[] = [];
    const gateway = new CoreCommandGateway(async (command) => { commands.push(commandName(command)); if (typeof command !== "string" && "Execute" in command) active = command.Execute.args?.tab === 30 ? "left" : "right"; if (typeof command !== "string" && "SetFilter" in command) committed[active] = command.SetFilter.pattern ?? ""; return null; });
    const make = (side: PaneSide, tab: number) => createFilePanelSortOrchestrator({ queryCore: queryFor(() => committed[side], []), commandGateway: gateway, pane: () => side, tab: () => tab, refreshWorkspace: async () => workspace(side, tab), publish: () => undefined, fail: () => undefined });
    const units = { left: () => make("left", 30).filter("L", request), right: () => make("right", 40).filter("R", request) };
    await Promise.all([units[first](), units[second]()]);
    expect(committed).toEqual({ left: "L", right: "R" });
    expect(commands.filter((item) => item.startsWith("filter:"))).toEqual(first === "left" ? ["filter:L", "filter:R"] : ["filter:R", "filter:L"]);
  });

  it("suppresses stale refetch publication and preserves the newest projection", async () => {
    let committed = ""; let releaseOld!: () => void; const oldGate = new Promise<void>((resolve) => { releaseOld = resolve; }); const publications: PanelProjection[] = [];
    const gateway = new CoreCommandGateway(async (command) => { if (typeof command !== "string" && "SetFilter" in command) committed = command.SetFilter.pattern ?? ""; return null; });
    let oldQueryCount = 0;
    const queryCore = async (value: Query): Promise<QueryResult> => { const captured = committed; if (captured === "old" && oldQueryCount++ === 0) await oldGate; return typeof value !== "string" && "PaneChrome" in value ? { PaneChrome: chrome(captured) } : { Window: windowResult(captured.length) }; };
    const orchestrator = createFilePanelSortOrchestrator({ queryCore, commandGateway: gateway, pane: () => "left", tab: () => 3, refreshWorkspace: async () => workspace("left", 3), publish: (projection) => publications.push(projection), fail: () => undefined });
    const old = orchestrator.filter("old", request); while (committed !== "old") await Promise.resolve(); const newest = orchestrator.filter("newest", request); releaseOld();
    await expect(old).resolves.toBe("superseded"); await expect(newest).resolves.toBe("published");
    expect(publications.map((item) => item.chrome.filter)).toEqual(["newest"]);
  });

  it("keeps the committed chrome pair when Workspace total starts a window-only refresh", async () => {
    let committed = "";
    const publications: PanelProjection[] = [];
    const gateway = new CoreCommandGateway(async (command) => {
      if (typeof command !== "string" && "SetFilter" in command) committed = command.SetFilter.pattern ?? "";
      return null;
    });
    const queryCore = queryFor(() => committed, []);
    let orchestrator!: ReturnType<typeof createFilePanelSortOrchestrator>;
    orchestrator = createFilePanelSortOrchestrator({
      queryCore,
      commandGateway: gateway,
      pane: () => "left",
      tab: () => 3,
      refreshWorkspace: async () => {
        void orchestrator.fetchWindow(request);
        return workspace("left", 3);
      },
      publish: (projection) => publications.push(projection),
      fail: () => undefined,
    });

    await expect(orchestrator.filter("amber", request)).resolves.toBe("published");
    await Promise.resolve();

    expect(publications.at(-1)?.chrome.filter).toBe("amber");
    expect(publications.at(-1)?.window.total).toBe("amber".length);
  });

  it("reports a current window-only rejection through the panel failure path", async () => {
    const failures: string[] = [];
    const orchestrator = createFilePanelSortOrchestrator({
      queryCore: async () => { throw new Error("current window rejected"); },
      commandGateway: new CoreCommandGateway(async () => null),
      pane: () => "left",
      tab: () => 3,
      refreshWorkspace: async () => workspace("left", 3),
      publish: () => undefined,
      fail: (message) => failures.push(message),
    });

    await orchestrator.fetchWindow(request);
    expect(failures).toEqual(["current window rejected"]);
  });

  it("ignores a superseded window-only rejection", async () => {
    let rejectOld!: (reason: Error) => void;
    const oldWindow = new Promise<QueryResult>((_resolve, reject) => { rejectOld = reject; });
    let calls = 0;
    const failures: string[] = [];
    const orchestrator = createFilePanelSortOrchestrator({
      queryCore: async () => calls++ === 0 ? oldWindow : { Window: windowResult(1) },
      commandGateway: new CoreCommandGateway(async () => null),
      pane: () => "left",
      tab: () => 3,
      refreshWorkspace: async () => workspace("left", 3),
      chrome: () => chrome(null),
      publish: () => undefined,
      fail: (message) => failures.push(message),
    });

    const old = orchestrator.fetchWindow(request);
    await orchestrator.fetchWindow(request);
    rejectOld(new Error("superseded window rejected"));
    await old;
    expect(failures).toEqual([]);
  });

  it.each(["mutation", "refetch"] as const)("preserves projection and reports %s rejection", async (kind) => {
    const publications: PanelProjection[] = []; const failures: string[] = [];
    const gateway = new CoreCommandGateway(async (command) => { if (kind === "mutation" && typeof command !== "string" && "SetFilter" in command) throw new Error("mutation rejected"); return null; });
    const orchestrator = createFilePanelSortOrchestrator({ queryCore: async () => { if (kind === "refetch") throw new Error("refetch rejected"); return { PaneChrome: chrome("next") }; }, commandGateway: gateway, pane: () => "left", tab: () => 3, refreshWorkspace: async () => workspace("left", 3), publish: (projection) => publications.push(projection), fail: (message) => failures.push(message) });
    await expect(orchestrator.filter("next", request)).resolves.toBe("failed");
    expect(publications).toEqual([]); expect(failures).toEqual([`${kind} rejected`]);
  });
});
