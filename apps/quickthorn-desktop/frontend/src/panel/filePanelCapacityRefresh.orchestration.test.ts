import { createRoot, createSignal } from "solid-js";
import { describe, expect, it } from "vitest";
import { CoreCommandGateway } from "../coreCommandGateway";
import type { PaneChromeSnapshot, Query, QueryResult, WindowResult, WorkspaceSnapshot } from "../generated/api";
import { createFilePanelSortOrchestrator } from "./filePanelSortOrchestrator";
import { createTabBoundPanelProjection } from "./tabBoundPanelProjection";
import type { WindowRequest } from "./window";

const oldRequest = { offset: 0, len: 20 };
const newRequest = { offset: 20, len: 20 };

const chrome = (path: string, availableBytes: number, filter = "committed"): PaneChromeSnapshot => ({
  breadcrumbs: [{ label: path, target: path }],
  capacity: { available_bytes: availableBytes, total_bytes: 100 },
  filter,
  path,
  provider_kind: "Virtual",
  provider_label: "Fixture",
  sort_key: "Name",
  sort_direction: "Asc",
});

const windowResult = (name: string): WindowResult => ({
  complete: true,
  cursor_index: 0,
  enumeration_phase: "Complete",
  generation: 1,
  listing_error: null,
  total: 100,
  rows: [{ name, size: 1, mtime: 0, is_dir: false, is_symlink: false, is_hidden: false, selected: false }],
});

const workspace = (): WorkspaceSnapshot => ({
  active_side: "left",
  left: { side: "left", active_tab: 3, tabs: [] },
  right: { side: "right", active_tab: 4, tabs: [] },
}) as WorkspaceSnapshot;

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((onResolve, onReject) => {
    resolve = onResolve;
    reject = onReject;
  });
  return { promise, resolve, reject };
}

function fixture(
  queryCore: (query: Query) => Promise<QueryResult>,
  recordRoundtrip?: (milliseconds: number) => void,
) {
  return createRoot((dispose) => {
    const [tab, setTab] = createSignal(3);
    const state = createTabBoundPanelProjection(tab);
    const failures: string[] = [];
    state.publish(3, chrome("/cold", 90), windowResult("old-row"), oldRequest);
    state.editDraft("draft-in-progress");
    const options = {
      queryCore,
      commandGateway: new CoreCommandGateway(async () => null),
      pane: () => "left" as const,
      tab,
      refreshWorkspace: async () => workspace(),
      chrome: state.chrome,
      window: state.window,
      publish: (projection: { tab: number; chrome: PaneChromeSnapshot; window: WindowResult }, request: WindowRequest, chromeFresh: boolean) => {
        state.publish(projection.tab, projection.chrome, projection.window, request, chromeFresh);
      },
      publishChrome: state.publishChrome,
      fail: (message: string) => failures.push(message),
      recordRoundtrip,
    };
    const orchestrator = createFilePanelSortOrchestrator(options);
    const refreshChrome = () => orchestrator.refreshChrome();
    return { dispose, failures, orchestrator, refreshChrome, setTab, state };
  });
}

describe("capacity-only pane chrome refresh orchestration", () => {
  it("merges chrome while preserving rows, held request, and draft, and rejects a wrong tab", () => {
    const value = fixture(async () => { throw new Error("query not expected"); });
    const rows = value.state.window();
    const held = value.state.held();
    expect(value.state.publishChrome(3, chrome("/warm", 25, "new-committed"))).toBe(true);
    expect(value.state.chrome()?.path).toBe("/warm");
    expect(value.state.window()).toBe(rows);
    expect(value.state.held()).toBe(held);
    expect(value.state.draft()).toBe("draft-in-progress");

    expect(value.state.publishChrome(4, chrome("/wrong-tab", 10))).toBe(false);
    expect(value.state.chrome()?.path).toBe("/warm");
    value.dispose();
  });

  it.each(["capacity-first", "window-first"] as const)(
    "keeps the newest window when the %s request completes first",
    async (order) => {
      const capacity = deferred<QueryResult>();
      const window = deferred<QueryResult>();
      const value = fixture((query) => {
        if (typeof query !== "string" && "PaneChrome" in query) return capacity.promise;
        return window.promise;
      });

      const capacityRun = value.refreshChrome();
      const windowRun = value.orchestrator.fetchWindow(newRequest);
      if (order === "capacity-first") {
        capacity.resolve({ PaneChrome: chrome("/warm", 25) });
        await capacityRun;
        window.resolve({ Window: windowResult("new-row") });
        await windowRun;
      } else {
        window.resolve({ Window: windowResult("new-row") });
        await windowRun;
        capacity.resolve({ PaneChrome: chrome("/warm", 25) });
        await capacityRun;
      }

      expect(value.state.chrome()?.path).toBe("/warm");
      expect(value.state.window()?.rows[0]?.name).toBe("new-row");
      expect(value.state.held()).toEqual(newRequest);
      expect(value.state.draft()).toBe("draft-in-progress");
      expect(value.failures).toEqual([]);
      value.dispose();
    },
  );

  it("coalesces capacity revisions during a cold full projection and refreshes after its successful publish", async () => {
    const fullChrome = deferred<QueryResult>();
    const fullWindow = deferred<QueryResult>();
    const warmCapacity = deferred<QueryResult>();
    let chromeQueries = 0;
    const value = fixture((query) => {
      if (typeof query !== "string" && "PaneChrome" in query) {
        chromeQueries += 1;
        return chromeQueries === 1 ? fullChrome.promise : warmCapacity.promise;
      }
      return fullWindow.promise;
    });

    const fullRun = value.orchestrator.initial(newRequest);
    let settledRefreshes = 0;
    const refreshes = [value.refreshChrome(), value.refreshChrome()];
    for (const refresh of refreshes) void refresh.then(() => { settledRefreshes += 1; });
    await Promise.resolve();
    expect(chromeQueries).toBe(1);
    expect(settledRefreshes).toBe(0);
    const rows = windowResult("full-row");
    fullChrome.resolve({ PaneChrome: { ...chrome("/full", 40, "full-filter"), capacity: null } });
    fullWindow.resolve({ Window: rows });
    await fullRun;
    expect(chromeQueries).toBe(2);
    expect(settledRefreshes).toBe(0);
    expect(value.state.chrome()?.capacity).toBeNull();

    warmCapacity.resolve({ PaneChrome: chrome("/full", 25, "new-committed") });
    await Promise.all(refreshes);

    expect(settledRefreshes).toBe(2);
    expect(value.state.chrome()?.path).toBe("/full");
    expect(value.state.chrome()?.capacity?.available_bytes).toBe(25);
    expect(value.state.window()).toBe(rows);
    expect(value.state.held()).toBe(newRequest);
    // Dirty draft survives the fresh publish (typing is protected).
    expect(value.state.draft()).toBe("draft-in-progress");
    expect(value.failures).toEqual([]);
    value.dispose();
  });

  it("settles queued capacity after a failed full projection and lets recovery publish its own chrome", async () => {
    const failedChrome = deferred<QueryResult>();
    const failedWindow = deferred<QueryResult>();
    const recoveredChrome = deferred<QueryResult>();
    const recoveredWindow = deferred<QueryResult>();
    let chromeQueries = 0;
    let windowQueries = 0;
    const value = fixture((query) => {
      if (typeof query !== "string" && "PaneChrome" in query) {
        chromeQueries += 1;
        return [failedChrome, recoveredChrome][chromeQueries - 1]!.promise;
      }
      windowQueries += 1;
      return [failedWindow, recoveredWindow][windowQueries - 1]!.promise;
    });

    const failedRun = value.orchestrator.initial(newRequest);
    let refreshSettled = false;
    const refreshRun = value.refreshChrome().then(() => { refreshSettled = true; });
    await Promise.resolve();
    failedChrome.reject(new Error("full projection failed"));
    failedWindow.resolve({ Window: windowResult("failed-row") });
    await failedRun;
    await Promise.resolve();
    expect(chromeQueries).toBe(1);
    expect(refreshSettled).toBe(true);
    await refreshRun;
    expect(value.state.chrome()?.path).toBe("/cold");
    expect(value.state.window()?.rows[0]?.name).toBe("old-row");
    expect(value.state.held()).toEqual(oldRequest);
    expect(value.state.draft()).toBe("draft-in-progress");

    const recoveredRun = value.orchestrator.fetch(newRequest);
    const rows = windowResult("recovered-row");
    recoveredChrome.resolve({ PaneChrome: chrome("/recovered", 30, "recovered-filter") });
    recoveredWindow.resolve({ Window: rows });
    await recoveredRun;
    expect(chromeQueries).toBe(2);
    expect(value.state.chrome()?.capacity?.available_bytes).toBe(30);
    expect(value.state.window()).toBe(rows);
    expect(value.state.held()).toBe(newRequest);
    // Dirty draft survives the fresh publish (typing is protected).
    expect(value.state.draft()).toBe("draft-in-progress");
    expect(value.failures).toEqual(["full projection failed"]);
    value.dispose();
  });

  it("settles capacity requested after the current full projection has already failed", async () => {
    const failedChrome = deferred<QueryResult>();
    const failedWindow = deferred<QueryResult>();
    let chromeQueries = 0;
    const value = fixture((query) => {
      if (typeof query !== "string" && "PaneChrome" in query) {
        chromeQueries += 1;
        return failedChrome.promise;
      }
      return failedWindow.promise;
    });

    const failedRun = value.orchestrator.initial(newRequest);
    failedChrome.reject(new Error("full projection failed before hydration"));
    failedWindow.resolve({ Window: windowResult("failed-row") });
    await failedRun;

    const rows = value.state.window();
    const held = value.state.held();
    let refreshSettled = false;
    const refreshRun = value.refreshChrome().then(() => { refreshSettled = true; });
    await Promise.resolve();

    expect(refreshSettled).toBe(true);
    await refreshRun;
    expect(chromeQueries).toBe(1);
    expect(value.state.chrome()?.path).toBe("/cold");
    expect(value.state.window()).toBe(rows);
    expect(value.state.held()).toBe(held);
    expect(value.state.draft()).toBe("draft-in-progress");
    expect(value.failures).toEqual(["full projection failed before hydration"]);
    value.dispose();
  });

  it("settles an in-flight capacity caller when the newer current full projection fails", async () => {
    const staleCapacity = deferred<QueryResult>();
    const failedChrome = deferred<QueryResult>();
    const failedWindow = deferred<QueryResult>();
    const recoveredChrome = deferred<QueryResult>();
    const recoveredWindow = deferred<QueryResult>();
    const staleAttemptFinished = deferred<void>();
    let chromeQueries = 0;
    let windowQueries = 0;
    let roundtrips = 0;
    const value = fixture((query) => {
      if (typeof query !== "string" && "PaneChrome" in query) {
        chromeQueries += 1;
        return [staleCapacity, failedChrome, recoveredChrome][chromeQueries - 1]!.promise;
      }
      windowQueries += 1;
      return [failedWindow, recoveredWindow][windowQueries - 1]!.promise;
    }, () => {
      roundtrips += 1;
      if (roundtrips === 2) staleAttemptFinished.resolve();
    });

    let capacitySettled = false;
    const capacityRun = value.refreshChrome().then(() => { capacitySettled = true; });
    const failedRun = value.orchestrator.fetch(newRequest);
    failedChrome.reject(new Error("newer full projection failed"));
    failedWindow.resolve({ Window: windowResult("failed-row") });
    await failedRun;
    await Promise.resolve();

    expect(capacitySettled).toBe(true);
    expect(value.state.chrome()?.path).toBe("/cold");
    expect(value.state.window()?.rows[0]?.name).toBe("old-row");

    const recoveryRun = value.orchestrator.fetch(newRequest);
    recoveredChrome.resolve({ PaneChrome: chrome("/recovered", 35, "recovered-filter") });
    recoveredWindow.resolve({ Window: windowResult("recovered-row") });
    await recoveryRun;
    expect(chromeQueries).toBe(3);

    staleCapacity.resolve({ PaneChrome: chrome("/stale-capacity", 1, "stale-filter") });
    await staleAttemptFinished.promise;
    await capacityRun;

    expect(chromeQueries).toBe(3);
    expect(value.state.chrome()?.path).toBe("/recovered");
    expect(value.state.chrome()?.capacity?.available_bytes).toBe(35);
    expect(value.state.window()?.rows[0]?.name).toBe("recovered-row");
    expect(value.state.held()).toEqual(newRequest);
    // Dirty draft survives the fresh publish (typing is protected).
    expect(value.state.draft()).toBe("draft-in-progress");
    expect(value.failures).toEqual(["newer full projection failed"]);
    value.dispose();
  });

  it("retries a capacity refresh after a newer full projection publishes", async () => {
    const capacity = deferred<QueryResult>();
    const fullChrome = deferred<QueryResult>();
    const fullWindow = deferred<QueryResult>();
    const retriedCapacity = deferred<QueryResult>();
    const retryStarted = deferred<void>();
    let chromeQueries = 0;
    const value = fixture((query) => {
      if (typeof query !== "string" && "PaneChrome" in query) {
        chromeQueries += 1;
        if (chromeQueries === 3) retryStarted.resolve();
        return [capacity, fullChrome, retriedCapacity][chromeQueries - 1]!.promise;
      }
      return fullWindow.promise;
    });

    const capacityRun = value.refreshChrome();
    let capacitySettled = false;
    void capacityRun.then(() => { capacitySettled = true; });
    const fullRun = value.orchestrator.fetch(newRequest);
    fullChrome.resolve({ PaneChrome: chrome("/full", 40, "full-filter") });
    fullWindow.resolve({ Window: windowResult("full-row") });
    await fullRun;
    capacity.resolve({ PaneChrome: chrome("/stale-capacity", 1) });
    await retryStarted.promise;

    expect(chromeQueries).toBe(3);
    expect(capacitySettled).toBe(false);
    expect(value.state.chrome()?.path).toBe("/full");

    retriedCapacity.resolve({ PaneChrome: chrome("/full", 25, "latest-capacity") });
    await capacityRun;

    expect(value.state.chrome()?.path).toBe("/full");
    expect(value.state.chrome()?.capacity?.available_bytes).toBe(25);
    expect(value.state.window()?.rows[0]?.name).toBe("full-row");
    expect(value.state.held()).toEqual(newRequest);
    // Dirty draft survives the fresh publish (typing is protected).
    expect(value.state.draft()).toBe("draft-in-progress");
    expect(value.failures).toEqual([]);
    value.dispose();
  });

  it("keeps only the latest capacity result and treats rejection as a no-op", async () => {
    const first = deferred<QueryResult>();
    const second = deferred<QueryResult>();
    const rejected = deferred<QueryResult>();
    let query = 0;
    const value = fixture(() => [first, second, rejected][query++]!.promise);

    const firstRun = value.refreshChrome();
    const secondRun = value.refreshChrome();
    first.resolve({ PaneChrome: chrome("/stale", 80) });
    await firstRun;
    expect(value.state.chrome()?.path).toBe("/cold");

    second.resolve({ PaneChrome: chrome("/latest", 20) });
    await secondRun;
    expect(value.state.chrome()?.path).toBe("/latest");

    const rejectedRun = value.refreshChrome();
    rejected.reject(new Error("optional capacity failed"));
    await rejectedRun;
    expect(value.state.chrome()?.path).toBe("/latest");
    expect(value.state.window()?.rows[0]?.name).toBe("old-row");
    expect(value.state.held()).toEqual(oldRequest);
    expect(value.state.draft()).toBe("draft-in-progress");
    expect(value.failures).toEqual([]);
    value.dispose();
  });

  it("does not merge into an absent or changed-tab projection", async () => {
    const capacity = deferred<QueryResult>();
    const value = fixture(() => capacity.promise);
    const run = value.refreshChrome();
    value.setTab(4);
    capacity.resolve({ PaneChrome: chrome("/wrong-tab", 10) });
    await run;

    expect(value.state.chrome()).toBeNull();
    expect(value.state.window()).toBeNull();
    expect(value.state.held()).toBeNull();
    expect(value.state.draft()).toBe("");
    expect(value.failures).toEqual([]);
    value.dispose();
  });
});
