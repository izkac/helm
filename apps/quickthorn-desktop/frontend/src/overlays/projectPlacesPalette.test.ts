import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { coreCommands, execute } from "../coreCommandGateway";
import { CoreError } from "../coreError";
import type { ApiError, FolderOpenContext, FolderOpenResult, QueryResult } from "../generated/api";
import { createShellCommandActivator, routeShellCommand } from "../shellCommandRoute";
import { hotlistPickerSource, shellOverlayForCommand } from "./routing";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

it("palette Add to favorites opens the Project picker and does not dispatch", async () => {
  expect(shellOverlayForCommand("hotlist.project_add_favorite")).toBe("hotlist");
  expect(hotlistPickerSource("hotlist.project_add_favorite")).toBe("project");
  expect(hotlistPickerSource("hotlist.go")).toBe("favorites");
  const execute = vi.fn(async () => undefined);
  const onExecuted = vi.fn();
  await expect(routeShellCommand("hotlist.project_add_favorite", {
    execute,
    activeTab: () => 1,
    confirmDelete: { mark: () => ({ tab: 1, executions: 0, invalidations: 0 }), request: () => true },
    onExecuted,
    onNeedsName: vi.fn(),
    onNeedsRename: vi.fn(),
    onNeedsHotlist: vi.fn(),
    onFailed: vi.fn(),
  })).resolves.toEqual({ kind: "executed" });
  expect(execute).not.toHaveBeenCalled();
  expect(onExecuted).toHaveBeenCalledExactlyOnceWith("hotlist.project_add_favorite");
});

describe("palette Show through the production shell activator (KF19)", () => {
  const id = "hotlist.project_show_file";
  const context: FolderOpenContext = {
    source: { pane: "left", tab: 17, route_generation: 4 },
    other: { pane: "right", tab: 29, route_generation: 8 },
  };
  const receipt = (status: FolderOpenResult["status"], error?: ApiError): QueryResult => ({
    FolderOpen: { intent: "show-file-receipt", status, tab: context.source.tab, error },
  });
  const dispatchedShow = () => invoke.mock.calls.filter(([command]) => command === "dispatch_command");
  const capturedContexts = () => invoke.mock.calls.filter(([command, args]) => command === "run_query" && "FolderContext" in args.query);
  function shell(activeTab = () => context.source.tab) {
    const onExecuted = vi.fn(), onFailed = vi.fn();
    return {
      onExecuted, onFailed,
      activate: createShellCommandActivator({
        execute, activeTab,
        confirmDelete: { mark: tab => ({ tab, executions: 0, invalidations: 0 }), request: () => true },
        onExecuted, onFailed, onNeedsName: vi.fn(), onNeedsRename: vi.fn(), onNeedsHotlist: vi.fn(),
      }),
    };
  }
  async function settle() { for (let turn = 0; turn < 30; turn++) await Promise.resolve(); }
  beforeEach(() => { invoke.mockReset(); vi.useFakeTimers(); });
  afterEach(async () => { await coreCommands.awaitIdle(); vi.useRealTimers(); });

  it("captures once before a pane switch, dispatches the typed source, and waits for opened", async () => {
    let activeTab = context.source.tab;
    let releaseCapture!: (result: QueryResult) => void, releaseArrival!: (result: QueryResult) => void;
    const capture = new Promise<QueryResult>(resolve => { releaseCapture = resolve; });
    const arrival = new Promise<QueryResult>(resolve => { releaseArrival = resolve; });
    invoke.mockImplementation(async (command, args) => {
      if (command === "run_query" && "FolderContext" in args.query) return capture;
      if (command === "run_query" && "FolderOpen" in args.query) return arrival;
      if (command === "dispatch_command") return receipt("pending");
      throw new Error(`Unexpected IPC ${command}`);
    });
    const adapter = shell(() => activeTab);
    let completed = false;
    const activation = adapter.activate(id).then(result => { completed = true; return result; });
    try {
      await settle();
      expect(capturedContexts()).toEqual([["run_query", { query: { FolderContext: { pane: undefined } } }]]);
      expect(dispatchedShow()).toEqual([]);
      activeTab = context.other.tab;
      releaseCapture({ FolderContext: context }); await settle();
      expect(dispatchedShow()).toEqual([["dispatch_command", { command: { Execute: { id, args: { context: context.source } } } }]]);
      expect(completed).toBe(false);
      expect(adapter.onExecuted).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(20);
      expect(invoke).toHaveBeenCalledWith("run_query", { query: { FolderOpen: { intent: "show-file-receipt" } } });
      expect(completed).toBe(false);
      expect(adapter.onExecuted).not.toHaveBeenCalled();
      releaseArrival(receipt("opened"));
      await expect(activation).resolves.toEqual({ kind: "executed" });
      expect(capturedContexts()).toHaveLength(1);
      expect(dispatchedShow()).toHaveLength(1);
      expect(adapter.onExecuted).toHaveBeenCalledExactlyOnceWith(id);
      expect(adapter.onFailed).not.toHaveBeenCalled();
    } finally {
      releaseCapture({ FolderContext: context }); releaseArrival(receipt("opened"));
      await vi.runAllTimersAsync(); await activation;
    }
  });

  it.each(["preflight", "late"])("reports a typed %s refusal without success", async stage => {
    const refusal: ApiError = { kind: "Vfs", reason: "Project file unavailable", target: "/project/.quickthorn", action: "Restore the project folder" };
    invoke.mockImplementation(async (command, args) => {
      if (command === "run_query" && "FolderContext" in args.query) return { FolderContext: context };
      if (command === "run_query" && "FolderOpen" in args.query) return receipt("failed", refusal);
      if (command === "dispatch_command") { if (stage === "preflight") throw refusal; return receipt("pending"); }
      throw new Error(`Unexpected IPC ${command}`);
    });
    const adapter = shell(), activation = adapter.activate(id);
    await vi.runAllTimersAsync();
    await expect(activation).resolves.toEqual({ kind: "failed" });
    expect(capturedContexts()).toHaveLength(1);
    expect(dispatchedShow()).toEqual([["dispatch_command", { command: { Execute: { id, args: { context: context.source } } } }]]);
    expect(adapter.onFailed).toHaveBeenCalledExactlyOnceWith(new CoreError(refusal).message);
    expect(adapter.onExecuted).not.toHaveBeenCalled();
  });

  it("does not dispatch if capturing the invoking pane is refused", async () => {
    const refusal: ApiError = { kind: "ProjectPlaceStale", reason: "Invoking pane changed", action: "Reopen the command", target: null };
    invoke.mockImplementation(async (command) => {
      if (command === "run_query") throw refusal;
      return receipt("opened");
    });
    const adapter = shell();
    await expect(adapter.activate(id)).resolves.toEqual({ kind: "failed" });
    expect(capturedContexts()).toHaveLength(1);
    expect(dispatchedShow()).toEqual([]);
    expect(adapter.onFailed).toHaveBeenCalledExactlyOnceWith(new CoreError(refusal).message);
    expect(adapter.onExecuted).not.toHaveBeenCalled();
  });

  it.each([null, receipt("cancelled")])("never reports success for an absent or cancelled receipt (%j)", async result => {
    invoke.mockImplementation(async (command) => command === "run_query" ? { FolderContext: context } : result);
    const adapter = shell();
    await expect(adapter.activate(id)).resolves.toEqual({ kind: "failed" });
    expect(adapter.onFailed).toHaveBeenCalledExactlyOnceWith(result === null ? "expected a FolderOpen result" : "Folder opening cancelled");
    expect(adapter.onExecuted).not.toHaveBeenCalled();
  });
});
