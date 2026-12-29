import type { Command, PaneChromeSnapshot, SortKey } from "../generated/api";

export type VisibleSortKey = "Name" | "Ext" | "Size" | "Mtime";

export interface SortHeaderModel {
  key: VisibleSortKey;
  visibleLabel: string;
  visibleIndicator: "↑" | "↓" | "";
  accessibleName: string;
  pressed: boolean;
}

const labels: Record<VisibleSortKey, string> = {
  Name: "Name",
  Ext: "Extension",
  Size: "Size",
  Mtime: "Modified",
};

/**
 * Project core sort state onto the four visible controls without local state.
 * A fed pane's rows are find hits in the order they were found until the
 * pane sorts them (UX-10, `find_results.sorted`): before that, core still
 * reports the folder's sort (it comes back on Close results), so no header
 * claims it; after, the chrome's sort is the rows' own.
 */
export function paneSortHeaders(chrome: PaneChromeSnapshot): SortHeaderModel[] {
  if (chrome.listing_kind === "find_results" && chrome.find_results?.sorted !== true) {
    return (["Name", "Ext", "Size", "Mtime"] as const).map((key) => ({
      key,
      pressed: false,
      visibleIndicator: "",
      visibleLabel: key === "Ext" ? "Ext" : labels[key],
      accessibleName: `${labels[key]}, find results are in the order they were found`,
    }));
  }
  const activeVisibleKey: VisibleSortKey = chrome.sort_key;
  const direction = chrome.sort_direction === "Asc" ? "ascending" : "descending";
  const indicator = chrome.sort_direction === "Asc" ? "↑" : "↓";

  return (["Name", "Ext", "Size", "Mtime"] as const).map((key) => {
    const pressed = key === activeVisibleKey;
    const coreLabel = labels[activeVisibleKey];
    const label = labels[key];
    return {
      key,
      pressed,
      visibleIndicator: pressed ? indicator : "",
      visibleLabel: key === "Ext" ? "Ext" : label,
      accessibleName: pressed
        ? `${label}, sorted by ${coreLabel} ${direction}`
        : `${label}, current sort is ${coreLabel} ${direction}`,
    };
  });
}

/**
 * Whether two header projections render identically.
 *
 * Every bounded window publish hands the panel its chrome again and
 * `paneSortHeaders` builds fresh models each time. `<For>` matches by identity,
 * so an unchanged sort used to rebuild all four buttons on every scroll step;
 * WebKit then laid the pane out once without the header's content and clamped
 * the listing's scrollTop by that height near the listing end, leaving End's
 * last row hidden (`pane-mouse-actions` 3.4). The panel's header memo compares
 * with this, so the rendered buttons stay until the sort really changes.
 */
export function sameSortHeaders(previous: readonly SortHeaderModel[], next: readonly SortHeaderModel[]): boolean {
  return previous.length === next.length && previous.every((header, index) => {
    const other = next[index];
    return other != null
      && header.key === other.key
      && header.pressed === other.pressed
      && header.visibleIndicator === other.visibleIndicator
      && header.visibleLabel === other.visibleLabel
      && header.accessibleName === other.accessibleName;
  });
}

/** Registered semantic action; omitted direction leaves same-key toggling to core. */
export function sortHeaderCommand(key: SortKey): Command {
  return { Execute: { id: "view.sort", args: { key } } };
}
