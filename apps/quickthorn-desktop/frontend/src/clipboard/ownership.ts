import { createSingleFlightTrailingRequest } from "../listingRefreshGate";
import type { ClipboardNative } from "./controller";

type ObservationHost = Pick<Window, "setInterval" | "clearInterval" | "addEventListener" | "removeEventListener">;

/** Observe unpasted offers too. Native code skips owner reads when no Cut is tracked. */
export function observeClipboardOwnership(
  native: Pick<ClipboardNative, "reconcile">,
  changed: () => void | Promise<void>,
  failed: (error: unknown) => void,
  host: ObservationHost = window,
): () => void {
  let active = true;
  let running = false;
  const check = async () => {
    if (!active || running) return;
    running = true;
    try {
      if (await native.reconcile() && active) await changed();
    } catch (error) {
      if (active) failed(error);
    } finally { running = false; }
  };
  const poll = () => { void check(); };
  const interval = host.setInterval(poll, 1000);
  host.addEventListener("focus", poll);
  poll();
  return () => {
    active = false;
    host.clearInterval(interval);
    host.removeEventListener("focus", poll);
  };
}

/** Reconciliation can change rows without a directory watch event. */
export function createReconciledPaneRefresh(
  readWorkspace: () => Promise<{left: {active_tab: number}; right: {active_tab: number}}>,
  invalidate: (tab: number) => void,
  failed: (error: unknown) => void,
): () => void {
  return createSingleFlightTrailingRequest(async () => {
    try {
      const snapshot = await readWorkspace();
      invalidate(snapshot.left.active_tab);
      invalidate(snapshot.right.active_tab);
    } catch (error) { failed(error); }
  });
}
