import type { FolderOpenResult, PaneSide, WorkspaceSnapshot } from "../generated/api";

/** Finish the shell refresh using the tab returned by the original open. */
export async function finishFavoriteChordOpen(result: FolderOpenResult, shell: {
  refresh: () => WorkspaceSnapshot | null | undefined | Promise<WorkspaceSnapshot | null | undefined>;
  overlayOwnsFocus: () => boolean;
  focus: (side: PaneSide) => void;
}): Promise<void> {
  const snapshot = await shell.refresh();
  if (result.tab == null || !snapshot || shell.overlayOwnsFocus() || document.querySelector('dialog[open]')) return;
  const owner = [snapshot.left, snapshot.right].find(column => column.side === snapshot.active_side && column.active_tab === result.tab);
  if (owner) shell.focus(owner.side);
}
