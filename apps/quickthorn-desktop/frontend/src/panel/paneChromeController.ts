import type { AddressedCommand, AddressedOutcome, CoreCommandGateway } from "../coreCommandGateway";
import type { PaneChromeSnapshot, PaneSide, Query, QueryResult, SortKey, WindowResult } from "../generated/api";
import type { WindowRequest } from "./window";
import { sortHeaderCommand } from "./sortHeaders";

type EscapeIntent<C, W> = Omit<AddressedCommand<C, W>, "mutation" | "publish"> & {
  publish: AddressedCommand<C, W>["publish"];
  focusRows: () => void;
};

/** Pure controller seam; component event/focus wiring lands with pane chrome. */
export async function clearQuickFilterOnEscape<C, W>(
  gateway: CoreCommandGateway,
  intent: EscapeIntent<C, W>,
): Promise<AddressedOutcome> {
  const outcome = await gateway.addressed({
    pane: intent.pane,
    tab: intent.tab,
    mutation: { SetFilter: { pattern: "" } },
    refreshWorkspace: intent.refreshWorkspace,
    refetch: intent.refetch,
    publish: intent.publish,
  });
  if (outcome === "published") intent.focusRows();
  return outcome;
}


export type CoreQuery = (query: Query) => Promise<QueryResult>;

/** Refresh only bounded pane chrome, preserving the already-rendered window. */
export async function fetchPaneChrome(
  queryCore: CoreQuery,
  tab: number,
): Promise<{ tab: number; chrome: PaneChromeSnapshot }> {
  const result = await queryCore({ PaneChrome: { tab } });
  if (!("PaneChrome" in result)) {
    throw new Error(`expected a PaneChrome result, got ${Object.keys(result)[0]}`);
  }
  return { tab, chrome: result.PaneChrome };
}

/** Fetch the exact bounded chrome/window pair displayed by one FilePanel. */
export async function fetchPanelProjection(
  queryCore: CoreQuery,
  tab: number,
  request: WindowRequest,
): Promise<{ tab: number; chrome: PaneChromeSnapshot; window: WindowResult }> {
  for (let attempt = 0; attempt < 3; attempt++) {
    const [chromeResult, windowResult] = await Promise.all([
      queryCore({ PaneChrome: { tab } }),
      queryCore({ ListWindow: { tab, offset: request.offset, len: request.len } }),
    ]);
    if (!("PaneChrome" in chromeResult)) {
      throw new Error(`expected a PaneChrome result, got ${Object.keys(chromeResult)[0]}`);
    }
    if (!("Window" in windowResult)) {
      throw new Error(`expected a Window result, got ${Object.keys(windowResult)[0]}`);
    }
    if (matchingPanelSource(chromeResult.PaneChrome, windowResult.Window)) {
      return { tab, chrome: chromeResult.PaneChrome, window: windowResult.Window };
    }
  }
  throw new Error("Folder changed while reading its display; retrying on the next update");
}

/** Legacy chrome has no source; current core always supplies it. */
export function matchingPanelSource(chrome: PaneChromeSnapshot, window: WindowResult): boolean {
  return chrome.source_id == null || chrome.source_id === window.source_id;
}

/** Scroll/stream hot path: exactly one bounded ListWindow query. */
export async function fetchPanelWindow(
  queryCore: CoreQuery,
  tab: number,
  request: WindowRequest,
): Promise<{ tab: number; window: WindowResult }> {
  const result = await queryCore({ ListWindow: { tab, offset: request.offset, len: request.len } });
  if (!("Window" in result)) {
    throw new Error(`expected a Window result, got ${Object.keys(result)[0]}`);
  }
  return { tab, window: result.Window };
}

export interface PaneChromeProjection {
  tab: number;
  chrome: PaneChromeSnapshot;
  window: WindowResult;
}
export type PaneChromeActionIntent = {
  pane: PaneSide;
  tab: number;
  refreshWorkspace: () => Promise<import("../generated/api").WorkspaceSnapshot>;
  refetch: () => Promise<PaneChromeProjection>;
  publish: (result: PaneChromeProjection) => void;
};

function addressedProjection(gateway: CoreCommandGateway, intent: PaneChromeActionIntent, mutation: import("../generated/api").Command): Promise<AddressedOutcome> {
  return gateway.addressed<PaneChromeSnapshot, WindowResult>({
    pane: intent.pane,
    tab: intent.tab,
    mutation,
    refreshWorkspace: intent.refreshWorkspace,
    refetch: intent.refetch,
    publish: intent.publish,
  });
}

/** Run a visible header action as one addressed gateway unit. */
export function sortPaneByHeader(
  gateway: CoreCommandGateway,
  intent: Omit<AddressedCommand<PaneChromeSnapshot, WindowResult>, "mutation">,
  key: SortKey,
): Promise<AddressedOutcome> {
  return gateway.addressed({ ...intent, mutation: sortHeaderCommand(key) });
}

/** Echo a core-produced cumulative target byte-for-byte. */
export function navigatePaneBreadcrumb(gateway: CoreCommandGateway, intent: PaneChromeActionIntent, target: string): Promise<AddressedOutcome> {
  return addressedProjection(gateway, intent, { Navigate: { path: target } });
}

/** Re-open one pane's exact active tab without relying on current focus. */
export function refreshPane(
  gateway: CoreCommandGateway,
  intent: PaneChromeActionIntent,
): Promise<AddressedOutcome> {
  return addressedProjection(gateway, intent, {
    Execute: { id: "nav.refresh" },
  });
}

/** Return one pane's active tab through its existing history stack. */
export function historyBackPane(
  gateway: CoreCommandGateway,
  intent: PaneChromeActionIntent,
): Promise<AddressedOutcome> {
  return addressedProjection(gateway, intent, {
    Execute: { id: "nav.history_back" },
  });
}

/**
 * Stop one pane's active tab's in-flight enumeration. `Command::CancelListing`
 * is a unit variant — it serializes as the bare string `"CancelListing"`, no
 * tab field, because `gateway.addressed` already activates the pane's tab
 * before dispatching the mutation.
 */
export function cancelPaneListing(
  gateway: CoreCommandGateway,
  intent: PaneChromeActionIntent,
): Promise<AddressedOutcome> {
  return addressedProjection(gateway, intent, "CancelListing");
}

/**
 * The fed pane's Close results action (`desktop-find` "Desktop results have
 * a direct pane-local exit"): return exactly the tab this pane showed when
 * the user clicked to its own folder listing, via `find.close_results`.
 *
 * The tab is captured NOW, before the command waits in the gateway queue, and
 * core resolves that id itself — no `tab.activate` first (unlike every other
 * pane-chrome action here), so closing an inactive pane's results never moves
 * active-pane focus. This is not tab closure and does not cancel the search.
 *
 * Refresh happens only after core accepted the close: the workspace snapshot
 * (FilePanel's chrome identity flips back to the directory, so its reveal
 * effect lands the restored cursor with normal clamping) and this pane's
 * chrome/window, published only while the pane still shows the captured tab.
 * A refused close (e.g. the tab was closed meanwhile → `UnknownTab`) rejects
 * and publishes nothing, so the caller can report it locally.
 */
export function closeFindResults(
  gateway: CoreCommandGateway,
  intent: PaneChromeActionIntent,
): Promise<AddressedOutcome> {
  const { pane, tab, refreshWorkspace, refetch, publish } = intent;
  return gateway.tabAddressed<PaneChromeSnapshot, WindowResult>({
    pane,
    tab,
    mutation: { Execute: { id: "find.close_results", args: { tab } } },
    refreshWorkspace,
    refetch,
    publish,
  });
}
