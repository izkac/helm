import type { PaneSide, WorkspaceSnapshot } from "./generated/api";

export interface DockScope {
  pane: PaneSide;
  tab: number;
  folder: string;
}

export function dockScope(workspace: WorkspaceSnapshot, pane = workspace.active_side): DockScope | undefined {
  const column = workspace[pane];
  const tab = column.tabs.find(tab => tab.tab === column.active_tab);
  if (tab?.path == null) return;
  return { pane, tab: tab.tab, folder: tab.path };
}

export function sameDockScope(a?: DockScope, b?: DockScope): boolean {
  return a === b || (a != null && b != null && a.pane === b.pane && a.tab === b.tab && a.folder === b.folder);
}
