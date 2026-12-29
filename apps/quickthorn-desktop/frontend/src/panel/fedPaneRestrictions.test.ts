import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import { descendants, expressionReaches, literalAttr, renderSourceTree, type JsxNode } from "../jsxSourceTree";
import { createFilePanelSortOrchestrator } from "./filePanelSortOrchestrator";
import { CoreCommandGateway } from "../coreCommandGateway";
import { fedPaneCore as fakeCore, FIND_SOURCE, folderSource, type FakeTab } from "./fedPaneTestCore";
import { FED_FILTER_REASON, fedPaneRestrictionFor } from "./fedPaneRestrictions";
import { fileSourceOf } from "./fileSource";
import { closeFindResults } from "./paneChromeController";
import { createTabBoundPanelProjection } from "./tabBoundPanelProjection";

/**
 * workspace-find-redesign task 4.5, revised by UX-10 — a fed pane is a list
 * of hits from many folders. Core sorts and marks those hits itself, so sort
 * and selection work there and file tools act on the marked hits; only the
 * quick filter (and Refresh) stay off, and the desktop says so instead of
 * accepting the key and doing nothing. File tools act on the hit while fed
 * and on the real folder entry once the results are closed.
 */

describe("fed pane restriction reasons", () => {
  it("names the restriction for the quick filter only, and only while fed", () => {
    expect(fedPaneRestrictionFor("ui.quick_filter_open", "find_results")).toBe(FED_FILTER_REASON);
    // The palette's / keymap's quick filter with a pattern is the same no-op.
    expect(fedPaneRestrictionFor("nav.quick_filter", "find_results")).toBe(FED_FILTER_REASON);
    // UX-10: sort, every selection command and file tools run on fed results.
    for (const id of [
      "view.sort",
      "select.all",
      "select.toggle",
      "select.toggle_at",
      "select.toggle_size",
      "select.pattern",
      "select.pattern_deselect",
      "select.invert",
      "select.range_down",
      "select.clear",
      "select.context_prepare",
      "find.close_results",
      "cursor.down",
      "file.copy",
      "file.move",
      "file.delete",
      "file.pack",
      "view.open",
    ]) {
      expect(fedPaneRestrictionFor(id, "find_results"), id).toBeNull();
    }
    for (const id of ["view.sort", "ui.quick_filter_open", "nav.quick_filter", "select.all"]) {
      expect(fedPaneRestrictionFor(id, "directory"), id).toBeNull();
      expect(fedPaneRestrictionFor(id, undefined), id).toBeNull();
    }
    // The reason tells the user the way out.
    expect(FED_FILTER_REASON).toMatch(/Close results/);
  });
});

const PANEL = descendants(renderSourceTree(new URL("./FilePanel.tsx", import.meta.url), "FilePanel"));
const FED = /isFedPane\(|listing_kind\s*===\s*["']find_results["']/;

function only(match: (node: JsxNode) => boolean, what: string): JsxNode {
  const found = PANEL.filter(match);
  expect(found, what).toHaveLength(1);
  return found[0]!;
}
const attrReaches = (node: JsxNode, name: string, target: RegExp) => {
  const attr = node.attrs.get(name);
  return attr != null && expressionReaches(node, attr.expression, target);
};

describe("FilePanel makes fed restrictions visible", () => {
  it("keeps the sort headers live while fed (UX-10)", () => {
    const header = only((node) => node.tag === "button" && (node.attrs.get("data-testid")?.expression ?? "").includes("paneSortTestId"), "sort header button");
    expect(header.attrs.has("disabled")).toBe(false);
  });

  it("disables the quick filter toggle and field with the reason", () => {
    const toggle = only((node) => node.tag === "button" && literalAttr(node, "class") === "panel__filter-toggle", "filter toggle");
    expect(attrReaches(toggle, "disabled", FED)).toBe(true);
    expect(attrReaches(toggle, "title", /FED_FILTER_REASON/)).toBe(true);
    const field = only((node) => node.tag === "input" && literalAttr(node, "type") === "search", "quick filter field");
    expect(attrReaches(field, "disabled", FED)).toBe(true);
  });

  it("keeps the row checkboxes live while fed (UX-10)", () => {
    const check = only((node) => node.tag === "input" && literalAttr(node, "type") === "checkbox", "row checkbox");
    expect(check.attrs.has("disabled")).toBe(false);
  });

  it("counts a fed pane's own marked hits in its footer", () => {
    // UX-10: core answers `SelectionSummary` for a fed tab with its marked
    // hits (the folder's marks wait underneath), which is what F5 copies.
    const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
    const memo = panel.slice(panel.indexOf("const selectionSummary = createMemo("), panel.indexOf("const renderedCursorOptionId"));
    expect(memo).toMatch(/summary:\s*coreSelectionSummary\(\)/);
  });

  it("shows a Find results heading instead of the folder's breadcrumbs while fed", () => {
    const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
    const at = panel.indexOf('class="panel__breadcrumbs"');
    expect(panel.slice(at, panel.indexOf(">", at))).toMatch(/hidden=\{fedPane\(\)(?: \|\| pathEdit\(\) != null)?\}/);
    const heading = panel.slice(panel.lastIndexOf("<Show", at), at);
    expect(heading).toMatch(/listing_kind === "find_results"/);
    expect(heading).toMatch(/findResultsHeading\(info\(\)\)/);
  });

  it("says the restriction when a quick filter command runs in a fed pane", () => {
    const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
    const start = main.indexOf("function handleExecutedCommand(");
    const body = main.slice(start, main.indexOf("\n  }\n", start));
    const check = body.indexOf("fedPaneRestrictionFor(id,");
    expect(check, "handleExecutedCommand consults fedPaneRestrictionFor").toBeGreaterThan(0);
    expect(check).toBeLessThan(body.indexOf('if (id === "ui.quick_filter_open")'));
    expect(body.slice(check, check + 300)).toMatch(/setMessage\(restricted\)/);
  });
});

/** The fake core behind the real, production `CoreCommandGateway`. */
function fedPaneCore(options: Parameters<typeof fakeCore>[0]) {
  const core = fakeCore(options);
  return { ...core, gateway: new CoreCommandGateway(core.send) };
}

const HITS = ["/search/deep/app.log", "/search/other/db.log"];
const LEFT: FakeTab = { tab: 1, side: "left", path: "/work", entries: ["notes.txt"], cursor: 0, fed: false };
const RIGHT: FakeTab = { tab: 7, side: "right", path: "/logs", entries: ["old", "older", "oldest"], cursor: 2, fed: true };
const REQUEST = { offset: 0, len: 50 };

describe("file tools follow what the pane shows", () => {
  it("target the full hit path while fed and the restored folder entry after Close results", async () => {
    const core = fedPaneCore({ hits: HITS, tabs: [LEFT, RIGHT], activeSide: "right" });
    const shown = () => core.activeTab("right");
    const projection = createTabBoundPanelProjection(shown);
    const orchestrator = createFilePanelSortOrchestrator({
      queryCore: core.query,
      commandGateway: core.gateway,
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
    // What FilePanel registers for this pane (`registerFileSource`) and the
    // file tools / clipboard / Properties capture through `renderedFileSource`.
    const source = () => fileSourceOf("right", shown(), projection.window());

    await orchestrator.initial(REQUEST);
    const fedSource = source();
    expect(fedSource?.source_id).toBe(FIND_SOURCE);
    expect(core.exportFiles(fedSource!)).toEqual([HITS[0]]);

    await orchestrator.exitFindResults(RIGHT.tab, REQUEST, (intent) => closeFindResults(core.gateway, intent));

    const restored = source();
    expect(restored?.source_id).toBe(folderSource(RIGHT.tab));
    expect(core.exportFiles(restored!)).toEqual([`${RIGHT.path}/${RIGHT.entries[RIGHT.cursor]}`]);
    // A capture taken while fed can no longer act on the closed overlay.
    expect(() => core.exportFiles(fedSource!)).toThrow(/stale source/);
  });

  it("FilePanel registers exactly that source for its pane", () => {
    const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
    expect(panel).toMatch(/registerFileSource\(props\.side, \(\) => fileSourceOf\(props\.side, props\.tab, window_\(\)\), initialReading\)/);
  });
});
