import { describe, expect, it } from "vitest";

import { CoreCommandGateway } from "../coreCommandGateway";
import type { PaneChromeSnapshot, Query, QueryResult, Row, WindowResult } from "../generated/api";
import { createFilePanelSortOrchestrator } from "./filePanelSortOrchestrator";
import type { WindowRequest } from "./window";

/**
 * UX audit 2026-11-17 (delete flicker): while a delete shrank the listing
 * under a scrolled pane, each refresh asked for the window at the old scroll
 * offset, got back fewer (or no) rows because the listing had become shorter,
 * and published them. The spacer then shrank, the browser clamped the scroll
 * position, and the pane showed nothing for 100–200 ms until a scroll event
 * fetched the last page — twice a second for the rest of the delete.
 */
const chrome: PaneChromeSnapshot = {
  breadcrumbs: [],
  path: "/S/Test",
  provider_kind: "Virtual",
  provider_label: "Fixture",
  sort_key: "Name",
  sort_direction: "Asc",
};

function listingOf(total: number, hasParent = false) {
  const queries: WindowRequest[] = [];
  const queryCore = async (query: Query): Promise<QueryResult> => {
    if (typeof query === "string" || !("ListWindow" in query)) throw new Error(`unexpected query: ${JSON.stringify(query)}`);
    const { offset, len } = query.ListWindow;
    queries.push({ offset, len });
    const rows = Array.from({ length: Math.max(0, Math.min(offset + len, total) - offset) }, (_, i) => ({ name: `f${offset + i}` }) as unknown as Row);
    const window: WindowResult = { complete: true, cursor_index: null, enumeration_phase: "Complete", generation: 7, listing_error: null, rows, total, ...(hasParent ? { has_parent_entry: true } : {}) };
    return { Window: window };
  };
  return { queries, queryCore };
}

function orchestratorOver(total: number, hasParent = false) {
  const listing = listingOf(total, hasParent);
  const published: { held: WindowRequest; window: WindowResult }[] = [];
  const orchestrator = createFilePanelSortOrchestrator({
    queryCore: listing.queryCore,
    commandGateway: new CoreCommandGateway(async () => null),
    pane: () => "left",
    tab: () => 1,
    refreshWorkspace: async () => { throw new Error("not used"); },
    chrome: () => chrome,
    publish: (projection, held) => { published.push({ held, window: projection.window }); },
    fail: (message) => { throw new Error(`must not fail: ${message}`); },
  });
  return { orchestrator, published, queries: listing.queries };
}

describe("filePanelSortOrchestrator.fetchWindow when the listing shrank", () => {
  it("publishes the last full page instead of a window past the new end", async () => {
    const { orchestrator, published, queries } = orchestratorOver(100);

    await orchestrator.fetchWindow({ offset: 500, len: 40 });

    expect(published).toHaveLength(1);
    expect(published[0]?.held).toEqual({ offset: 60, len: 40 });
    expect(published[0]?.window.rows).toHaveLength(40);
    expect(queries).toEqual([{ offset: 500, len: 40 }, { offset: 60, len: 40 }]);
  });

  it("pulls a partly overhanging window back so the last screen stays covered", async () => {
    const { orchestrator, published } = orchestratorOver(100);

    await orchestrator.fetchWindow({ offset: 80, len: 40 });

    expect(published.at(-1)?.held).toEqual({ offset: 60, len: 40 });
    expect(published.at(-1)?.window.rows).toHaveLength(40);
  });

  it("asks only once when the window already fits", async () => {
    const { orchestrator, published, queries } = orchestratorOver(100);

    await orchestrator.fetchWindow({ offset: 20, len: 40 });

    expect(queries).toEqual([{ offset: 20, len: 40 }]);
    expect(published[0]?.held).toEqual({ offset: 20, len: 40 });
  });

  /**
   * Regression (found re-checking the T5 fix in the real app): the pane's
   * view counts the `..` row, so its last page starts one row later than the
   * content total suggests. Clamping to the content total pulled every
   * bottom-of-list window back by one row, the window never covered the
   * screen, and the pane refetched until the WebView renderer died (End or
   * Shift+End in any non-root folder).
   */
  it("treats the parent row as part of the view when finding the last page", async () => {
    const { orchestrator, published, queries } = orchestratorOver(100, true);

    await orchestrator.fetchWindow({ offset: 61, len: 40 });

    expect(queries).toEqual([{ offset: 61, len: 40 }]);
    expect(published[0]?.held).toEqual({ offset: 61, len: 40 });
  });

  it("keeps a short listing at offset 0", async () => {
    const { orchestrator, published, queries } = orchestratorOver(10);

    await orchestrator.fetchWindow({ offset: 0, len: 40 });

    expect(queries).toEqual([{ offset: 0, len: 40 }]);
    expect(published[0]?.window.rows).toHaveLength(10);
  });
});
