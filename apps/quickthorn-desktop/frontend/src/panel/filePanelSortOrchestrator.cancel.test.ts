import { describe, expect, it } from "vitest";

import { CoreCommandGateway } from "../coreCommandGateway";
import type { PaneChromeSnapshot, Query, QueryResult, WindowResult, WorkspaceSnapshot } from "../generated/api";
import { createFilePanelSortOrchestrator } from "./filePanelSortOrchestrator";

const chrome: PaneChromeSnapshot = {
  breadcrumbs: [],
  path: "/right",
  provider_kind: "Virtual",
  provider_label: "Fixture",
  sort_key: "Name",
  sort_direction: "Asc",
};
const cancelledWindow: WindowResult = {
  complete: true,
  cursor_index: null,
  enumeration_phase: "Cancelled",
  generation: 4,
  listing_error: null,
  rows: [],
  total: 0,
};
const workspace = {
  active_side: "right",
  left: { side: "left", active_tab: 1, tabs: [] },
  right: { side: "right", active_tab: 2, tabs: [] },
} as WorkspaceSnapshot;

async function fakeQueryCore(query: Query): Promise<QueryResult> {
  if (typeof query !== "string" && "PaneChrome" in query) return { PaneChrome: chrome };
  if (typeof query !== "string" && "ListWindow" in query) return { Window: cancelledWindow };
  throw new Error(`unexpected query: ${JSON.stringify(query)}`);
}

describe("filePanelSortOrchestrator.cancel", () => {
  it("dispatches the bare CancelListing command through the gateway for the pane's own tab, then publishes the refetched Cancelled window", async () => {
    const dispatched: unknown[] = [];
    const gateway = new CoreCommandGateway(async (command) => {
      dispatched.push(command);
      return null;
    });
    let published: { tab: number; window: WindowResult } | undefined;
    const orchestrator = createFilePanelSortOrchestrator({
      queryCore: fakeQueryCore,
      commandGateway: gateway,
      pane: () => "right",
      tab: () => 2,
      refreshWorkspace: async () => workspace,
      publish: (projection) => { published = { tab: projection.tab, window: projection.window }; },
      fail: (message) => { throw new Error(`orchestrator.cancel must not fail: ${message}`); },
    });

    const outcome = await orchestrator.cancel({ offset: 0, len: 50 });

    expect(outcome).toBe("published");
    expect(dispatched).toEqual([
      { Execute: { id: "tab.activate", args: { tab: 2 } } },
      "CancelListing",
    ]);
    expect(published).toEqual({ tab: 2, window: cancelledWindow });
  });

  it("reports isSettled() as false while a fetch is in flight and true once it settles", async () => {
    let resolveChrome!: (value: QueryResult) => void;
    const deferredQueryCore = async (query: Query): Promise<QueryResult> => {
      if (typeof query !== "string" && "PaneChrome" in query) {
        return new Promise((resolve) => { resolveChrome = resolve; });
      }
      return { Window: cancelledWindow };
    };
    const gateway = new CoreCommandGateway(async () => null);
    const orchestrator = createFilePanelSortOrchestrator({
      queryCore: deferredQueryCore,
      commandGateway: gateway,
      pane: () => "right",
      tab: () => 2,
      refreshWorkspace: async () => workspace,
      publish: () => {},
      fail: () => {},
    });

    expect(orchestrator.isSettled()).toBe(true);
    const pending = orchestrator.fetch({ offset: 0, len: 50 });
    expect(orchestrator.isSettled()).toBe(false);
    resolveChrome({ PaneChrome: chrome });
    await pending;
    expect(orchestrator.isSettled()).toBe(true);
  });
});
