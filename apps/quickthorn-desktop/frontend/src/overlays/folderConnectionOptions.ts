import { transportDraft } from "./savedLocationDrafts";
import { query } from "../api";
import type { NetworkLocationDraft } from "./addNetworkLocation";

/** Join the existing attempt; no second connection admission or folder capture. */
export async function loadFolderConnectionOptions(attempt: number): Promise<{ draft: NetworkLocationDraft; attempt: number }> {
  const result = await query({ ConnectionAttempt: { attempt } });
  if (!("ConnectionAttempt" in result) || !result.ConnectionAttempt)
    throw new Error("This sign-in is no longer available. Open the folder again.");
  const endpoint = result.ConnectionAttempt.endpoint;
  const draft: NetworkLocationDraft = endpoint.kind !== "smb"
    ? { type: endpoint.kind, ...transportDraft(endpoint), intent: "connect", nickname: endpoint.host, host: endpoint.host, port: endpoint.port, username: endpoint.username, remote_root: endpoint.remote_root ?? "/", auto_reconnect: false }
    : { type: "smb", intent: "connect", host: endpoint.host, share: endpoint.share ?? "", auto_reconnect: false };
  return { draft, attempt };
}
