import { describe, expect, it } from "vitest";

import { CoreCommandGateway } from "../coreCommandGateway";
import type {
  PaneChromeSnapshot,
  Query,
  QueryResult,
  WindowResult,
  WorkspaceSnapshot,
} from "../generated/api";
import { historyBackPane } from "./paneChromeController";
import { createFilePanelSortOrchestrator } from "./filePanelSortOrchestrator";

const chrome: PaneChromeSnapshot = {
  breadcrumbs: [],
  path: "/stalled",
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
  active_side: "left",
  left: { side: "left", active_tab: 1, tabs: [] },
  right: { side: "right", active_tab: 2, tabs: [] },
} as WorkspaceSnapshot;

async function fakeQueryCore(query: Query): Promise<QueryResult> {
  if (typeof query !== "string" && "PaneChrome" in query) return { PaneChrome: chrome };
  if (typeof query !== "string" && "ListWindow" in query) return { Window: cancelledWindow };
  throw new Error(`unexpected query: ${JSON.stringify(query)}`);
}

describe("addressed pane history Back", () => {
  it("activates the owning tab before nav.history_back and publishes its refreshed projection", async () => {
    const trace: unknown[] = [];
    const gateway = new CoreCommandGateway(async (command) => {
      trace.push(command);
      return null;
    });

    const outcome = await historyBackPane(gateway, {
      pane: "left",
      tab: 1,
      refreshWorkspace: async () => workspace,
      refetch: async () => ({ tab: 1, chrome, window: cancelledWindow }),
      publish: () => trace.push("publish"),
    });

    expect(outcome).toBe("published");
    expect(trace).toEqual([
      { Execute: { id: "tab.activate", args: { tab: 1 } } },
      { Execute: { id: "nav.history_back" } },
      "publish",
    ]);
  });

  it("exposes the same addressed path through the file-panel orchestrator", async () => {
    const dispatched: unknown[] = [];
    const gateway = new CoreCommandGateway(async (command) => {
      dispatched.push(command);
      return null;
    });
    let published: WindowResult | undefined;
    const orchestrator = createFilePanelSortOrchestrator({
      queryCore: fakeQueryCore,
      commandGateway: gateway,
      pane: () => "left",
      tab: () => 1,
      refreshWorkspace: async () => workspace,
      publish: (projection) => {
        published = projection.window;
      },
      fail: (message) => {
        throw new Error(`history Back must not fail: ${message}`);
      },
    });

    const outcome = await orchestrator.historyBack({ offset: 0, len: 50 });

    expect(outcome).toBe("published");
    expect(dispatched).toEqual([
      { Execute: { id: "tab.activate", args: { tab: 1 } } },
      { Execute: { id: "nav.history_back" } },
    ]);
    expect(published).toEqual(cancelledWindow);
  });
});
