/**
 * The shared SMB share read surface.
 *
 * Rewritten for workspace-network-browser task 5.1: the expanded in-menu
 * browser (`createNetworkBrowser`) retired with `NetworkPlaces`, so its
 * settle-loop, focus-restore, filter and setup-draft tests went with it —
 * the pane's Server route re-reads on `LocationsChanged` instead of polling,
 * and its own behaviour is covered by `src/panel/catalogueStates.test.ts`
 * and `cataloguePanel.source.test.ts`. The off-lock OS-mount refusal stays
 * covered by `smbMount.test.ts`.
 *
 * What must still hold here is the identity and read contract both the pane
 * and the existing setup dialog depend on.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { NetworkServer, NetworkShare, NetworkShares, OpenAttempt } from "../generated/api";

const query = vi.fn();
vi.mock("../api", () => ({ query: (...args: unknown[]) => query(...args) }));

import {
  isServerBrowsing,
  loadNetworkShares,
  nextShareBrowseRequestId,
  readOpenOutcomes,
} from "./networkShares";

const storage: NetworkShare = {
  host: "atheneum",
  share: "Storage",
  address: "smb://atheneum/Storage",
  mounts: [
    { location_id: "mount-a", disconnect_supported: true },
    { location_id: "mount-b", disconnect_supported: false, disconnect_reason: "Managed by administrator" },
  ],
  saved_nicknames: ["Work", "Home"],
};
const server: NetworkServer = {
  host: "atheneum",
  label: "Atheneum",
  address: "smb://atheneum",
  shares: [storage, { ...storage, share: "Public", address: "smb://atheneum/Public", mounts: [], saved_nicknames: [] }],
  truncated: false,
  browse: { request_id: 90, truncated: false },
};
const snapshot: NetworkShares = { servers: [server], browse_supported: true, truncated: false };

const attempt = (error?: string): OpenAttempt => ({
  host: "atheneum",
  share: "Storage",
  pane: "left",
  tab: 1,
  navigated: error == null,
  ...(error == null ? {} : { error }),
});

beforeEach(() => {
  query.mockReset().mockImplementation((request: unknown) =>
    Promise.resolve(request === "OpenOutcomes" ? { OpenOutcomes: [attempt()] } : { NetworkShares: snapshot }));
});

describe("cached share projection", () => {
  it("reads the cache without enumerating, keeping mounted and sibling shares", async () => {
    const read = await loadNetworkShares();

    expect(query).toHaveBeenCalledWith("NetworkShares");
    expect(query).toHaveBeenCalledTimes(1);
    expect(read.servers[0]?.shares).toEqual(server.shares);
    expect(read.servers[0]?.shares.map((share) => share.mounts.length)).toEqual([2, 0]);
  });

  it("refuses a result that is not the share projection rather than returning an empty one", async () => {
    query.mockResolvedValueOnce({ Locations: [] });
    await expect(loadNetworkShares()).rejects.toThrow("Could not read network shares");
  });
});

describe("browse request identity", () => {
  it("allocates ids above the id core already recorded, across callers", () => {
    const first = nextShareBrowseRequestId(server);
    const second = nextShareBrowseRequestId(server);

    expect(first).toBeGreaterThan(server.browse!.request_id);
    expect(second).toBeGreaterThan(first);
  });
});

describe("the pending marker is core's, not the caller's", () => {
  it("reports browsing only while core says the bounded worker has not reported", () => {
    const pending: NetworkShares = {
      ...snapshot,
      servers: [{ ...server, browse: { request_id: 91, truncated: false, pending: true } }],
    };

    expect(isServerBrowsing(pending, "atheneum")).toBe(true);
    // A request that was merely accepted — no `pending` — is not browsing.
    expect(isServerBrowsing(snapshot, "atheneum")).toBe(false);
    expect(isServerBrowsing(pending, "elsewhere")).toBe(false);
    expect(isServerBrowsing(null, "atheneum")).toBe(false);
  });
});

describe("finished off-lock opens", () => {
  it("hands back the attempt core reported, including its refusal", async () => {
    query.mockResolvedValueOnce({ OpenOutcomes: [attempt("Sign-in was cancelled.")] });
    const outcomes = await readOpenOutcomes();

    expect(outcomes).toEqual([attempt("Sign-in was cancelled.")]);
    expect(outcomes[0]?.navigated).toBe(false);
  });

  it("refuses an unrelated result instead of reporting no attempts", async () => {
    query.mockResolvedValueOnce({ NetworkShares: snapshot });
    await expect(readOpenOutcomes()).rejects.toThrow("Could not read the result of the open.");
  });
});
