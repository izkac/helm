/**
 * Pure helpers for the directory history overlay.
 */
import { query } from "../api";
import { dispatch } from "../coreCommandGateway";
import { paneRouteLabel } from "../paneRoutes";
import type { PaneRoute, PaneSide, QueryResult, TabHistory } from "../generated/api";

export type HistorySection = "back" | "forward";

export interface HistoryRow {
  section: HistorySection;
  label: string;
  route: PaneRoute;
}

/** Load the active tab's back/forward stacks. */
export async function loadTabHistory(): Promise<TabHistory> {
  const result: QueryResult = await query("TabHistory");
  if (!("TabHistory" in result)) {
    throw new Error(`expected a TabHistory result, got ${Object.keys(result)[0]}`);
  }
  return result.TabHistory;
}

/**
 * Flatten stacks into labeled rows for the picker — back first, then forward,
 * preserving oldest-first order from the query.
 */
export function flattenHistoryRows(history: TabHistory): HistoryRow[] {
  return [
    ...history.back.map((route) => ({ section: "back" as const, label: paneRouteLabel(route), route })),
    ...history.forward.map((route) => ({ section: "forward" as const, label: paneRouteLabel(route), route })),
  ];
}

/** Navigate the active tab to a chosen history path. */
export async function navigateToHistoryPath(route: PaneRoute, pane: PaneSide): Promise<void> {
  await dispatch({ NavigateRoute: { pane, route } });
}
