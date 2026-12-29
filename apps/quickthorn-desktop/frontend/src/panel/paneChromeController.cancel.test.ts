import { describe, expect, it } from "vitest";
import { CoreCommandGateway } from "../coreCommandGateway";
import type { PaneChromeSnapshot, WindowResult, WorkspaceSnapshot } from "../generated/api";
import { cancelPaneListing } from "./paneChromeController";

const workspace = {
  active_side: "left",
  left: { side: "left", active_tab: 1, tabs: [] },
  right: { side: "right", active_tab: 2, tabs: [] },
} as WorkspaceSnapshot;
const refreshedChrome: PaneChromeSnapshot = {
  breadcrumbs: [],
  path: "/right",
  provider_kind: "Virtual",
  provider_label: "Fixture",
  sort_key: "Name",
  sort_direction: "Asc",
};
const refreshedWindow: WindowResult = {
  complete: true,
  cursor_index: null,
  enumeration_phase: "Cancelled",
  generation: 3,
  listing_error: null,
  rows: [],
  total: 0,
};

describe("pane cancel-listing planner", () => {
  it("activates the pane's active tab, then dispatches the bare 'CancelListing' string — not an object with a tab field", async () => {
    // Wire fact under test: `Command::CancelListing` is a unit variant, so
    // it serializes over the wire as the bare string "CancelListing". A
    // regression that wraps it as `{ CancelListing: {...} }` or attaches a
    // tab field would fail this exact-array assertion.
    const trace: unknown[] = [];
    const gateway = new CoreCommandGateway(async (command) => {
      trace.push(command);
      return null;
    });
    const rightWorkspace = { ...workspace, active_side: "right" } as WorkspaceSnapshot;

    const outcome = await cancelPaneListing(gateway, {
      pane: "right",
      tab: 2,
      refreshWorkspace: async () => rightWorkspace,
      refetch: async () => ({ tab: 2, chrome: refreshedChrome, window: refreshedWindow }),
      publish: () => trace.push("publish"),
    });

    expect(outcome).toBe("published");
    expect(trace).toEqual([
      { Execute: { id: "tab.activate", args: { tab: 2 } } },
      "CancelListing",
      "publish",
    ]);
  });

  it("does not dispatch or publish when the pane's active tab moved on before activation lands", async () => {
    const trace: unknown[] = [];
    const gateway = new CoreCommandGateway(async (command) => {
      trace.push(command);
      return null;
    });
    // Workspace still reports tab 1 as active on the left — the caller
    // asked to cancel tab 2, so this must come back "stale" and never
    // reach the bare "CancelListing" dispatch.
    const outcome = await cancelPaneListing(gateway, {
      pane: "left",
      tab: 2,
      refreshWorkspace: async () => workspace,
      refetch: async () => ({ tab: 2, chrome: refreshedChrome, window: refreshedWindow }),
      publish: () => trace.push("publish"),
    });

    // Activation always fires before the staleness check runs (same shape
    // as `refreshPane`/`clearQuickFilterOnEscape`); what must not happen is
    // the "CancelListing" dispatch or a publish once the tab has moved on.
    expect(outcome).toBe("stale");
    expect(trace).toEqual([{ Execute: { id: "tab.activate", args: { tab: 2 } } }]);
  });
});
