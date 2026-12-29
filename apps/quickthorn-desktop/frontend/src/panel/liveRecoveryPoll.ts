import { createEffect, createMemo, onCleanup } from "solid-js";
import type { RecoveryTabSnapshot, WorkspaceSnapshot } from "../generated/api";
import { liveRetryFor } from "./recoveryPane";

/** Recovery observation continues while a remote pane holds a settled window. */
export function createDesktopRecoveryPoll(
  workspace: () => WorkspaceSnapshot | undefined | null,
  recoveryRows: () => readonly RecoveryTabSnapshot[],
  refresh: () => Promise<void>,
) {
  const shouldPoll = createMemo(() => {
    const snapshot = workspace();
    return recoveryRows().some((row) => liveRetryFor(row) != null)
      || (snapshot != null && [snapshot.left, snapshot.right].some(pane =>
        pane.tabs.some(tab => tab.tab === pane.active_tab
          && tab.route.kind === "file" && tab.route.remote != null)));
  });
  createEffect(() => {
    if (!shouldPoll()) return;
    const timer = setInterval(() => void refresh(), 2000);
    onCleanup(() => clearInterval(timer));
  });
}
