import { describe, expect, it } from "vitest";

import { CoreCommandGateway } from "../coreCommandGateway";
import type { Command, PaneChromeSnapshot, WindowResult, WorkspaceSnapshot } from "../generated/api";
import * as controller from "./paneChromeController";
import type { PaneChromeActionIntent, PaneChromeProjection } from "./paneChromeController";

/**
 * workspace-find-redesign task 1.2 — `desktop-find` "Desktop results have a
 * direct pane-local exit": the fed pane's Close results control dispatches
 * `find.close_results` with the clicked pane's captured TabId, separate from
 * tab closure, and refreshes only after core accepted it.
 *
 * Written RED: the pane chrome controller (home of the other pane-chrome
 * actions — refresh, history back, cancel listing) had no close-results
 * action. It is looked up by name so this file type-checks before it exists.
 *
 * Unlike those actions, this one must NOT go through
 * `CoreCommandGateway.addressed`, which activates the tab first: closing an
 * inactive pane's results must not move active-pane focus (spec scenario
 * "Inactive pane can close its own results"). Core resolves the explicit
 * `tab` itself (the argument every tab-addressed command uses).
 */

type CloseFindResults = (
  gateway: CoreCommandGateway,
  intent: PaneChromeActionIntent,
) => Promise<unknown>;

function closeFindResults(): CloseFindResults {
  const action = (controller as unknown as Record<string, unknown>)["closeFindResults"];
  expect(
    typeof action,
    "paneChromeController must export closeFindResults(gateway, intent)",
  ).toBe("function");
  return action as CloseFindResults;
}

/** The inactive right pane shows tab 7; the left pane (tab 1) is active. */
const CLICKED_TAB = 7;
const workspace = {
  active_side: "left",
  left: { side: "left", active_tab: 1, tabs: [] },
  right: { side: "right", active_tab: CLICKED_TAB, tabs: [] },
} as unknown as WorkspaceSnapshot;
const restoredChrome = {
  breadcrumbs: [],
  path: "/right",
  provider_kind: "Local",
  provider_label: "Local",
  sort_key: "Name",
  sort_direction: "Asc",
  listing_kind: "directory",
} as unknown as PaneChromeSnapshot;
const restoredWindow = {
  complete: true,
  cursor_index: 2,
  enumeration_phase: "Complete",
  generation: 4,
  listing_error: null,
  rows: [],
  source_id: 11,
  total: 3,
} as unknown as WindowResult;

interface Trace {
  events: string[];
  commands: Command[];
  published: PaneChromeProjection[];
}

function harness(options: {
  tab?: number;
  refetchTab?: number;
  refuse?: boolean;
  send?: (command: Command) => Promise<null>;
} = {}): { gateway: CoreCommandGateway; intent: PaneChromeActionIntent; trace: Trace } {
  const trace: Trace = { events: [], commands: [], published: [] };
  const gateway = new CoreCommandGateway(async (command) => {
    trace.commands.push(command);
    trace.events.push(`command:${commandId(command)}`);
    if (options.send != null) return options.send(command);
    if (options.refuse === true && commandId(command) === "find.close_results") {
      throw new Error("UnknownTab: 7");
    }
    return null;
  });
  const intent: PaneChromeActionIntent = {
    pane: "right",
    tab: options.tab ?? CLICKED_TAB,
    refreshWorkspace: async () => {
      trace.events.push("workspace");
      return workspace;
    },
    refetch: async () => {
      trace.events.push("refetch");
      return {
        tab: options.refetchTab ?? options.tab ?? CLICKED_TAB,
        chrome: restoredChrome,
        window: restoredWindow,
      };
    },
    publish: (result) => {
      trace.events.push("publish");
      trace.published.push(result);
    },
  };
  return { gateway, intent, trace };
}

function commandId(command: Command): string {
  if (typeof command === "string") return command;
  if ("Execute" in command) return command.Execute.id;
  return Object.keys(command)[0] ?? "?";
}

describe("closeFindResults (fed pane Close results)", () => {
  it("sends only find.close_results for the clicked tab — no activation, tab close or cancel", async () => {
    const { gateway, intent, trace } = harness();
    await closeFindResults()(gateway, intent);
    expect(trace.commands).toEqual([
      { Execute: { id: "find.close_results", args: { tab: CLICKED_TAB } } },
    ]);
  });

  it("refreshes the workspace and publishes the refetched pane only after core accepted the close", async () => {
    const { gateway, intent, trace } = harness();
    await closeFindResults()(gateway, intent);
    const command = trace.events.indexOf("command:find.close_results");
    expect(command).toBe(0);
    expect(trace.events.indexOf("workspace")).toBeGreaterThan(command);
    expect(trace.events.indexOf("refetch")).toBeGreaterThan(command);
    expect(trace.events.at(-1)).toBe("publish");
    expect(trace.published).toEqual([
      { tab: CLICKED_TAB, chrome: restoredChrome, window: restoredWindow },
    ]);
  });

  it("addresses the tab captured at click time even if the intent changes while queued", async () => {
    let release!: () => void;
    const blocker = new Promise<null>((resolve) => {
      release = () => resolve(null);
    });
    const { gateway, intent, trace } = harness({
      send: (command) => (commandId(command) === "earlier" ? blocker : Promise.resolve(null)),
    });
    // Queue an earlier command so the close waits behind it.
    const earlier = gateway.execute("earlier");
    const closing = closeFindResults()(gateway, intent);
    // Focus/tab changes before dispatch: the pane now shows another tab.
    intent.tab = 99;
    release();
    await earlier;
    await closing;
    expect(trace.commands).toContainEqual({
      Execute: { id: "find.close_results", args: { tab: CLICKED_TAB } },
    });
    expect(
      trace.commands.some(
        (command) =>
          commandId(command) === "find.close_results"
          && JSON.stringify(command).includes("99"),
      ),
    ).toBe(false);
  });

  it("a refused close rejects and publishes nothing", async () => {
    const { gateway, intent, trace } = harness({ refuse: true });
    await expect(closeFindResults()(gateway, intent)).rejects.toThrow();
    expect(trace.published).toEqual([]);
  });

  it("publishes nothing when the pane shows another tab by the time core accepted the close", async () => {
    const { gateway, intent, trace } = harness();
    // The refetch would still answer for the captured tab; only the
    // workspace says the pane moved on — that alone must stop the publish.
    intent.refreshWorkspace = async () => {
      trace.events.push("workspace");
      return {
        ...workspace,
        right: { side: "right", active_tab: 99, tabs: [] },
      } as unknown as WorkspaceSnapshot;
    };
    await closeFindResults()(gateway, intent);
    expect(trace.commands).toEqual([
      { Execute: { id: "find.close_results", args: { tab: CLICKED_TAB } } },
    ]);
    expect(trace.published).toEqual([]);
  });

  it("a late projection for a different tab is not published into this pane", async () => {
    const { gateway, intent, trace } = harness({ refetchTab: 8 });
    await closeFindResults()(gateway, intent);
    expect(trace.published).toEqual([]);
  });
});
