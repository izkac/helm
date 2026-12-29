import { displayPath } from "./nativePath";
import type { PaneRoute, TabSnapshot } from "./generated/api";

export function paneRouteLabel(route: PaneRoute): string {
  switch (route.kind) {
    case "file": return displayPath(route.path);
    case "git_revision": return `${route.requested_ref} (${route.short_oid})`;
    case "network": return "Network";
    case "server": return route.host;
    // N14 (workspace-network-recovery task 5.1): the pane body is
    // `UnavailablePanel`; the tab label keeps naming the retained path.
    case "unavailable": return displayPath(route.path);
    case "trash": return "Trash";
  }
}

export function isTrashRoute(route: PaneRoute): route is Extract<PaneRoute, { kind: "trash" }> {
  return route.kind === "trash";
}

type FileTabSnapshot = TabSnapshot & { path: string; total: number };
/** Only a real file-backed route may mount FilePanel or provide a file destination. */
export function fileTabSnapshot(tab: TabSnapshot): FileTabSnapshot | null {
  if ((tab.route.kind !== "file" && tab.route.kind !== "git_revision") || tab.path == null || tab.total == null) return null;
  return tab as FileTabSnapshot;
}
