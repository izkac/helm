import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import { CoreCommandGateway } from "../coreCommandGateway";
import { fedPaneCore, type FakeTab } from "./fedPaneTestCore";
import { visibleFilterText } from "./fedPaneRestrictions";
import { createFilePanelSortOrchestrator } from "./filePanelSortOrchestrator";
import { closeFindResults } from "./paneChromeController";
import { paneSortHeaders } from "./sortHeaders";
import { createTabBoundPanelProjection } from "./tabBoundPanelProjection";

/**
 * workspace-find-redesign 5.3 finding 5 — core keeps reporting the folder's
 * own quick filter and sort in a fed pane's chrome (they come back on Close
 * results), but the rows are the search's hits in discovery order, neither
 * filtered nor sorted. The pane must not show that filter text, a sort arrow
 * or "sorted by …" while fed, and shows them again once the results close.
 */

const HITS = ["/search/deep/app.log", "/search/other/db.log"];
const LEFT: FakeTab = { tab: 1, side: "left", path: "/work", entries: ["notes.txt"], cursor: 0, fed: false };
const RIGHT: FakeTab = {
  tab: 7,
  side: "right",
  path: "/logs",
  entries: ["old", "older", "oldest"],
  cursor: 0,
  fed: true,
  filter: "d",
  sortDirection: "Desc",
};
const REQUEST = { offset: 0, len: 50 };

async function fedRightPane() {
  const core = fedPaneCore({ hits: HITS, tabs: [LEFT, RIGHT], activeSide: "right" });
  const gateway = new CoreCommandGateway(core.send);
  const shown = () => core.activeTab("right");
  const projection = createTabBoundPanelProjection(shown);
  const orchestrator = createFilePanelSortOrchestrator({
    queryCore: core.query,
    commandGateway: gateway,
    pane: () => "right",
    tab: shown,
    refreshWorkspace: core.workspace,
    chrome: projection.chrome,
    window: projection.window,
    publish: (next, request, fresh) => projection.publish(next.tab, next.chrome, next.window, request, fresh),
    fail: (message) => {
      throw new Error(message);
    },
  });
  await orchestrator.initial(REQUEST);
  const closeResults = () =>
    orchestrator.exitFindResults(RIGHT.tab, REQUEST, (intent) => closeFindResults(gateway, intent));
  return { projection, closeResults };
}

describe("5.3 finding 5: a fed pane does not show its folder's filter or sort", () => {
  it("shows no filter text and no sort while fed, and the folder's own again after Close results", async () => {
    const { projection, closeResults } = await fedRightPane();

    const fed = projection.chrome()!;
    expect(fed.listing_kind).toBe("find_results");
    expect(fed.filter, "core still reports the folder's filter underneath").toBe(RIGHT.filter);
    expect(visibleFilterText(fed, projection.draft())).toBe("");
    const fedHeaders = paneSortHeaders(fed);
    expect(fedHeaders.map((header) => header.visibleIndicator)).toEqual(["", "", "", ""]);
    expect(fedHeaders.filter((header) => header.pressed)).toEqual([]);
    for (const header of fedHeaders) expect(header.accessibleName).not.toMatch(/sort/i);
    expect(fedHeaders.map((header) => header.accessibleName)[0]).toMatch(/order they were found/);

    await closeResults();

    const restored = projection.chrome()!;
    expect(restored.listing_kind).toBe("directory");
    expect(visibleFilterText(restored, projection.draft())).toBe(RIGHT.filter);
    const active = paneSortHeaders(restored).filter((header) => header.pressed);
    expect(active.map((header) => [header.key, header.visibleIndicator])).toEqual([["Name", "↓"]]);
    expect(active[0]!.accessibleName).toBe("Name, sorted by Name descending");
  });

  it("FilePanel shows the filter field through it and keeps the filter row closed while fed", () => {
    const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
    const input = panel.slice(panel.indexOf('type="search"'), panel.indexOf("onInput=", panel.indexOf('type="search"')));
    expect(input).toMatch(/value=\{visibleFilterText\(chrome\(\), draft\(\)\)\}/);
    expect(panel).toMatch(/const filterExpanded = \(\) => !fedPane\(\) && \(filterOpen\(\) \|\| draft\(\)\.length > 0\);/);
  });
});
