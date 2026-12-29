import { createEffect, createMemo, on, type Accessor } from "solid-js";

/** Refresh the live window only when the listing values actually change. */
export function createFilePanelForcedRefreshEffect(
  revision: Accessor<number | undefined>,
  total: Accessor<number>,
  forceRefresh: () => void,
): void {
  const revisionIdentity = createMemo(revision);
  const totalIdentity = createMemo(total);
  createEffect(on([revisionIdentity, totalIdentity], forceRefresh, { defer: true }));
}
