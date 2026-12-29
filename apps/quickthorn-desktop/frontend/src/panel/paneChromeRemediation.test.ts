import { describe, expect, it } from "vitest";
import type { PaneChromeSnapshot, Query, QueryResult, WindowResult } from "../generated/api";
import { fetchPanelProjection, fetchPanelWindow } from "./paneChromeController";

const chrome: PaneChromeSnapshot = { breadcrumbs: [], path: "/", provider_kind: "Local", provider_label: "Local", sort_key: "Name", sort_direction: "Asc" };
const windowResult: WindowResult = { complete: true, cursor_index: null, enumeration_phase: "Complete", generation: 1, listing_error: null, rows: [], total: 0 };

describe("pane projection work boundaries", () => {
  it("keeps chrome projection exact and repeated window work ListWindow-only", async () => {
    const seen: Query[] = [];
    const query = async (value: Query): Promise<QueryResult> => {
      seen.push(value);
      if (typeof value !== "string" && "PaneChrome" in value) return { PaneChrome: chrome };
      if (typeof value !== "string" && "ListWindow" in value) return { Window: windowResult };
      throw new Error("location store must not be reached");
    };
    await fetchPanelProjection(query, 7, { offset: 0, len: 20 });
    await fetchPanelWindow(query, 7, { offset: 20, len: 20 });
    await fetchPanelWindow(query, 7, { offset: 40, len: 20 });
    expect(seen).toEqual([
      { PaneChrome: { tab: 7 } }, { ListWindow: { tab: 7, offset: 0, len: 20 } },
      { ListWindow: { tab: 7, offset: 20, len: 20 } },
      { ListWindow: { tab: 7, offset: 40, len: 20 } },
    ]);
  });
});
