/**
 * Shared readers for the cached SMB share projection.
 *
 * The expanded in-menu browser that used to own a browse loop here retired
 * with task 5.1 — server browsing is the pane's Server route now
 * (`panel/CataloguePanel.tsx`), which re-reads on `LocationsChanged` instead
 * of polling. What is left is the identity and read surface that both the
 * pane and the existing setup dialog share.
 */
import { query } from "../api";
import type { NetworkServer, NetworkShares, OpenAttempt } from "../generated/api";

// Shared by the pane and setup; cached core IDs survive individual instances.
const browseIds = new Map<string, number>();
export function nextShareBrowseRequestId(server: NetworkServer): number {
  const next = Math.max(browseIds.get(server.host) ?? 0, server.browse?.request_id ?? 0) + 1;
  browseIds.set(server.host, next);
  return next;
}
/**
 * Finished asynchronous opens, reported once by core.
 *
 * `locations.open_smb_assist` returns as soon as core accepts it — the OS
 * mount helper runs off the workspace lock — so this is where a refusal (a
 * dismissed authentication dialog) becomes visible again.
 */
export async function readOpenOutcomes(): Promise<OpenAttempt[]> {
  const result = await query("OpenOutcomes");
  if (!("OpenOutcomes" in result)) throw new Error("Could not read the result of the open.");
  return result.OpenOutcomes;
}
export async function loadNetworkShares(read: typeof query = query): Promise<NetworkShares> {
  const result = await read("NetworkShares");
  if (!("NetworkShares" in result)) throw new Error("Could not read network shares. Try Refresh.");
  return result.NetworkShares;
}
/**
 * Is this server browsing right now, according to core?
 *
 * Derived from `ShareBrowseState.pending` rather than from "the command call
 * resolved": the browse runs on a worker outside the workspace lock, so
 * `locations.browse_shares` returns while the server is still enumerating.
 * Reading the flag also shows a browse another view started.
 */
export function isServerBrowsing(snapshot: NetworkShares | null, host: string): boolean {
  return snapshot?.servers.find((server) => server.host === host)?.browse?.pending === true;
}
