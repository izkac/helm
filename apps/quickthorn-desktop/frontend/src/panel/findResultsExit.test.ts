import { readFileSync } from "node:fs";
import { describe, expect, it, vi } from "vitest";

import { CoreError } from "../coreError";
import type { Command, PaneSide } from "../generated/api";
import { createFilePanelSortOrchestrator } from "./filePanelSortOrchestrator";
import { CoreCommandGateway } from "../coreCommandGateway";
import { fedPaneCore as fakeCore, FIND_SOURCE, folderSource, type FakeTab } from "./fedPaneTestCore";
import { closedTabIsActive, createFindResultsExit } from "./findResultsExit";
import { closeFindResults } from "./paneChromeController";
import { createTabBoundPanelProjection } from "./tabBoundPanelProjection";

/**
 * workspace-find-redesign task 4.4 — Close results after the click: the
 * captured tab only, one close in flight, honest local errors, late
 * responses ignored, and a restored pane (desktop-find "Close returns to the
 * folder", "Inactive pane can close its own results").
 *
 * Each pane here is the production path FilePanel wires: the real
 * `CoreCommandGateway`, orchestrator, tab-bound projection and
 * `closeFindResults`, behind the Close controller — over `fedPaneCore`.
 */

/** The fake core behind the real, production `CoreCommandGateway`. */
function fedPaneCore(options: Parameters<typeof fakeCore>[0]) {
  const core = fakeCore(options);
  return { ...core, gateway: new CoreCommandGateway(core.send) };
}

const HITS = ["/search/a/app.log", "/search/b/db.log", "/search/c/web.log"];
const LEFT: FakeTab = { tab: 1, side: "left", path: "/work", entries: ["notes.txt", "todo.md"], cursor: 1, fed: false };
const RIGHT: FakeTab = { tab: 7, side: "right", path: "/logs", entries: ["old", "older", "oldest", "zz"], cursor: 2, fed: true };
/** A second fed tab in the right pane — what a stray retarget would hit. */
const RIGHT_OTHER: FakeTab = { tab: 8, side: "right", path: "/other", entries: ["x"], cursor: 0, fed: true };
const REQUEST = { offset: 0, len: 50 };

function setup() {
  const core = fedPaneCore({ hits: HITS, tabs: [LEFT, RIGHT, RIGHT_OTHER], activeSide: "left" });
  return { core, right: pane(core, "right") };
}

function pane(core: ReturnType<typeof fedPaneCore>, side: PaneSide) {
  const shown = () => core.activeTab(side);
  const projection = createTabBoundPanelProjection(shown);
  const failures: string[] = [];
  const closed = vi.fn();
  const orchestrator = createFilePanelSortOrchestrator({
    queryCore: core.query,
    commandGateway: core.gateway,
    pane: () => side,
    tab: shown,
    refreshWorkspace: core.workspace,
    chrome: projection.chrome,
    window: projection.window,
    publish: (next, request, fresh) => projection.publish(next.tab, next.chrome, next.window, request, fresh),
    fail: (message) => failures.push(message),
  });
  const exit = createFindResultsExit({
    tab: shown,
    close: (tab) => orchestrator.exitFindResults(tab, REQUEST, (intent) => closeFindResults(core.gateway, intent)),
    closed,
  });
  return { orchestrator, projection, exit, failures, closed };
}

const closes = (commands: Command[]) =>
  commands.filter((command) => typeof command === "object" && "Execute" in command && command.Execute.id === "find.close_results");

describe("Close results after the click", () => {
  it("returns an inactive pane's own tab to its folder without touching the active pane", async () => {
    const { core, right } = setup();
    await right.orchestrator.initial(REQUEST);
    expect(right.projection.chrome()?.listing_kind).toBe("find_results");

    await expect(right.exit.close()).resolves.toBe("published");

    expect(core.commands).toEqual([{ Execute: { id: "find.close_results", args: { tab: RIGHT.tab } } }]);
    expect(core.activeSide()).toBe("left");
    expect(core.activeTab("left")).toBe(LEFT.tab);
    // Ordinary chrome and the folder's own listing, cursor where the folder left it.
    expect(right.projection.chrome()?.listing_kind).toBe("directory");
    expect(right.projection.chrome()?.path).toBe(RIGHT.path);
    expect(right.projection.window()?.source_id).toBe(folderSource(RIGHT.tab));
    expect(right.projection.window()?.rows.map((r) => r.name)).toEqual(RIGHT.entries);
    expect(right.projection.window()?.cursor_index).toBe(RIGHT.cursor);
    expect(right.closed).toHaveBeenCalledWith(RIGHT.tab, "published");
    expect(right.exit.error()).toBeNull();
    // The other fed tab is untouched.
    expect(core.tab(RIGHT_OTHER.tab)?.fed).toBe(true);
  });

  it("sends at most one close while one is in flight", async () => {
    const { core, right } = setup();
    await right.orchestrator.initial(REQUEST);
    const release = core.holdCommands();
    const first = right.exit.close();
    expect(right.exit.closing()).toBe(true);
    await expect(right.exit.close()).resolves.toBe("busy");
    await expect(right.exit.close()).resolves.toBe("busy");
    release();
    await expect(first).resolves.toBe("published");
    expect(closes(core.commands)).toHaveLength(1);
    expect(right.exit.closing()).toBe(false);
  });

  it("keeps the fed view and says why when core refuses, and a retry still works", async () => {
    const { core, right } = setup();
    await right.orchestrator.initial(REQUEST);
    core.refuseNextClose(
      new CoreError({ kind: "Vfs", reason: "Workspace is busy", target: null, action: "Try again in a moment" }),
    );

    await expect(right.exit.close()).resolves.toBe("failed");

    expect(right.projection.chrome()?.listing_kind).toBe("find_results");
    expect(right.projection.window()?.source_id).toBe(FIND_SOURCE);
    // A local, actionable error — not the pane's listing failure state.
    expect(right.failures).toEqual([]);
    const message = right.exit.error() ?? "";
    expect(message).toContain("Workspace is busy");
    expect(message).toMatch(/still shown/i);
    expect(message).toMatch(/Close results/);
    expect(right.closed).not.toHaveBeenCalled();
    expect(right.exit.closing()).toBe(false);

    await expect(right.exit.close()).resolves.toBe("published");
    expect(right.exit.error()).toBeNull();
    expect(right.projection.chrome()?.listing_kind).toBe("directory");
  });

  it("reports a tab closed before dispatch as its own error and never retargets", async () => {
    const { core, right } = setup();
    await right.orchestrator.initial(REQUEST);
    const release = core.holdCommands();
    const blocker = core.gateway.execute("earlier.command");
    const closing = right.exit.close();
    // The clicked tab is closed while the close waits; the pane now shows
    // another FED tab — exactly the one a fallback would wrongly close.
    core.closeTab(RIGHT.tab, RIGHT_OTHER.tab);
    release();
    await blocker;

    await expect(closing).resolves.toBe("failed");
    expect(closes(core.commands)).toEqual([{ Execute: { id: "find.close_results", args: { tab: RIGHT.tab } } }]);
    expect(core.tab(RIGHT_OTHER.tab)?.fed).toBe(true);
    expect(right.exit.error() ?? "").toMatch(/tab was closed/i);
    expect(right.closed).not.toHaveBeenCalled();
  });

  it("ignores the late response when the pane switched tabs before core answered", async () => {
    const { core, right } = setup();
    await right.orchestrator.initial(REQUEST);
    const release = core.holdCommands();
    const closing = right.exit.close();
    core.showTab("right", RIGHT_OTHER.tab);
    await right.orchestrator.initial(REQUEST);
    const shownBefore = right.projection.window();
    release();

    await expect(closing).resolves.toBe("stale");
    // Core closed the captured tab; the pane's current (other) tab is untouched.
    expect(core.tab(RIGHT.tab)?.fed).toBe(false);
    expect(core.tab(RIGHT_OTHER.tab)?.fed).toBe(true);
    expect(right.projection.window()).toBe(shownBefore);
    expect(right.projection.chrome()?.listing_kind).toBe("find_results");
    expect(right.exit.error()).toBeNull();
  });

  it("a refusal does not strand an earlier in-flight projection of the same pane", async () => {
    const { core, right } = setup();
    await right.orchestrator.initial(REQUEST);
    // A chrome fetch starts, then a Close is clicked and refused while the
    // fetch is still reading. The fetch's answer is still the truth.
    let releaseQuery!: () => void;
    const gate = new Promise<void>((resolve) => {
      releaseQuery = resolve;
    });
    const realQuery = core.query;
    let gated = true;
    const projection = right.projection;
    const failures: string[] = [];
    const orchestrator = createFilePanelSortOrchestrator({
      queryCore: async (value) => {
        if (gated) await gate;
        return realQuery(value);
      },
      commandGateway: core.gateway,
      pane: () => "right",
      tab: () => core.activeTab("right"),
      refreshWorkspace: core.workspace,
      chrome: projection.chrome,
      window: projection.window,
      publish: (next, request, fresh) => projection.publish(next.tab, next.chrome, next.window, request, fresh),
      fail: (message) => failures.push(message),
    });
    const fetching = orchestrator.fetch(REQUEST);
    core.refuseNextClose(new CoreError({ kind: "Vfs", reason: "Workspace is busy", target: null, action: null }));
    await expect(
      orchestrator.exitFindResults(RIGHT.tab, REQUEST, (intent) => closeFindResults(core.gateway, intent)),
    ).rejects.toThrow("Workspace is busy");
    // Meanwhile core changed what the tab shows (e.g. the search was closed
    // from Commands): the pending fetch must still be allowed to land it.
    core.tab(RIGHT.tab)!.fed = false;
    gated = false;
    releaseQuery();
    await fetching;
    expect(projection.chrome()?.listing_kind).toBe("directory");
    expect(failures).toEqual([]);
  });
});

describe("what the shell refreshes after a close", () => {
  it("quick view follows only a close of the active pane's shown tab", async () => {
    const { core } = setup();
    const workspace = await core.workspace();
    expect(closedTabIsActive(workspace, LEFT.tab)).toBe(true);
    expect(closedTabIsActive(workspace, RIGHT.tab)).toBe(false);
    expect(closedTabIsActive(workspace, RIGHT_OTHER.tab)).toBe(false);
  });

  it("main bumps quick view for an active close and keeps keyboard focus in the panes", () => {
    const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
    const start = main.indexOf("function findResultsClosed(");
    expect(start, "main.tsx declares findResultsClosed").toBeGreaterThan(0);
    const body = main.slice(start, main.indexOf("\n  }\n", start));
    expect(body).toMatch(/quickViewEnabled\(\)/);
    expect(body).toMatch(/closedTabIsActive\(/);
    expect(body).toMatch(/setQuickViewRevision\(\(n\) => n \+ 1\)/);
    expect(body).toMatch(/focusPaneRows\(resolveActiveSide\(\)\)/);
    // It never activates or re-targets anything itself.
    expect(body).not.toMatch(/tab\.activate|activateTab\(|execute\(/);
    expect(main).toMatch(/onFindResultsClosed=\{findResultsClosed\}/);
  });

  it("FilePanel drives Close results through the controller and shows its error in the pane", () => {
    const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
    expect(panel).toMatch(/createFindResultsExit\(\{/);
    expect(panel).toMatch(/closing=\{findResultsExit\.closing\(\)\}/);
    expect(panel).toMatch(/props\.onFindResultsClosed\?\.\(/);
    // The error outlives the fed view (a closed tab's pane may show a
    // folder next), so it is not inside the strip's fed-only Show.
    const errorAt = panel.indexOf("findResultsExit.error()");
    expect(errorAt).toBeGreaterThan(0);
    expect(panel.slice(errorAt, errorAt + 600)).toMatch(/role="alert"/);
    const stripStart = panel.indexOf("<FindResultsStrip");
    const stripEnd = panel.indexOf("</FindResultsStrip>");
    expect(errorAt < stripStart || errorAt > stripEnd).toBe(true);
  });

  it("gives focus back to Close results after a refusal, once the control is enabled again", async () => {
    // The busy control is disabled while core answers, which can drop focus;
    // the refusal hook runs only after it is enabled again.
    const seen: Array<{ tab: number; closing: boolean }> = [];
    const exit = createFindResultsExit({
      tab: () => RIGHT.tab,
      close: async () => {
        throw new CoreError({ kind: "Vfs", reason: "Workspace is busy", target: null, action: null });
      },
      refused: (tab) => seen.push({ tab, closing: exit.closing() }),
    });
    await expect(exit.close()).resolves.toBe("failed");
    expect(seen).toEqual([{ tab: RIGHT.tab, closing: false }]);

    const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
    expect(panel).toMatch(/refused: \(\) => restoreCloseResultsFocus\(\)/);
    const start = panel.indexOf("function restoreCloseResultsFocus(");
    expect(start, "FilePanel declares restoreCloseResultsFocus").toBeGreaterThan(0);
    const body = panel.slice(start, panel.indexOf("\n  }\n", start));
    // Only when focus was lost (to the page or the control itself) — never
    // stolen from wherever the user moved on to.
    expect(body).toMatch(/document\.activeElement/);
    expect(body).toMatch(/find-close/);
    expect(body).toMatch(/scroller\?\.focus\(\)/);
  });
});

