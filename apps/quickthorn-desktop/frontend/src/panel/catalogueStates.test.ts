/**
 * Catalogue and share-view states (workspace-network-browser task 5.3).
 *
 * The states this pins apart are exactly the ones the design says must never
 * be collapsed: a completed empty round, a filter with no matches, a missing
 * discovery helper, a partial failure that still returned rows, and a failed
 * enumeration that must keep the shares core already knows.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import type { CatalogueRow, NetworkServer, NetworkShare, NetworkShares } from "../generated/api";
import {
  catalogueEmptyState,
  nearbyFooter,
  shareViewState,
  unsupportedRowDetail,
  type DiscoveryPresentation,
} from "./cataloguePanel";

function row(overrides: Partial<CatalogueRow> = {}): CatalogueRow {
  return {
    id: "ep:smb:atheneum.local/multimedia",
    label: "Multimedia",
    host: "atheneum.local",
    share: "multimedia",
    address: "smb://atheneum.local/multimedia",
    protocol: "smb",
    observation: "not_observed",
    observed_at_ms: null,
    saved_nicknames: [],
    mounts: [],
    capabilities: { browsable_server: true, connect_supported: false, disconnect_supported: false, reason: null },
    ...overrides,
  };
}

function share(overrides: Partial<NetworkShare> = {}): NetworkShare {
  return {
    share: "multimedia",
    host: "atheneum.local",
    address: "smb://atheneum.local/multimedia",
    saved_nicknames: [],
    mounts: [],
    ...overrides,
  };
}

function server(overrides: Partial<NetworkServer> = {}): NetworkServer {
  return {
    host: "atheneum.local",
    label: "atheneum.local",
    address: "smb://atheneum.local",
    shares: [share(), share({ share: "storage", address: "smb://atheneum.local/storage", saved_nicknames: ["Storage"] })],
    truncated: false,
    browse: null,
    ...overrides,
  };
}

function snapshot(overrides: Partial<NetworkShares> = {}): NetworkShares {
  return { servers: [server()], truncated: false, browse_supported: true, browse_reason: null, ...overrides };
}

describe("catalogue empty states", () => {
  const complete: DiscoveryPresentation = { kind: "complete", text: "Discovery complete", detail: "", errors: [] };
  const empty: DiscoveryPresentation = {
    kind: "empty", text: "No servers found nearby",
    detail: "You can still connect using a server address.", errors: [],
  };
  const unavailable: DiscoveryPresentation = {
    kind: "unavailable", text: "Discovery is unavailable.",
    detail: "No discovery helper is installed", errors: [],
  };
  const partial: DiscoveryPresentation = {
    kind: "partial", text: "Some discovery methods are unavailable.", detail: "",
    errors: [{ service_type: "_smb._tcp", reason: "helper refused" }],
  };

  it("says nothing at all when the view has rows", () => {
    expect(catalogueEmptyState({ rows: [row()], filter: "", discovery: complete })).toBeNull();
  });

  it("keeps partial rows on screen rather than replacing them with an empty state", () => {
    expect(catalogueEmptyState({ rows: [row()], filter: "", discovery: partial })).toBeNull();
  });

  it("offers address entry and Refresh for a completed empty round without claiming an outage", () => {
    const state = catalogueEmptyState({ rows: [], filter: "", discovery: empty });
    expect(state?.kind).toBe("empty");
    expect(state?.title).toBe("No servers found nearby");
    expect(state?.actions).toEqual(["connect", "refresh"]);
    expect(`${state?.title} ${state?.hint}`.toLowerCase()).not.toContain("offline");
  });

  it("treats a filter with no matches as a filter problem, not an empty network", () => {
    const state = catalogueEmptyState({ rows: [], filter: "zzz", discovery: empty });
    expect(state?.kind).toBe("no-matches");
    expect(state?.actions).toEqual(["clear-filter"]);
    expect(state?.title).not.toBe("No servers found nearby");
  });

  it("states the platform reason when discovery itself is unavailable", () => {
    const state = catalogueEmptyState({ rows: [], filter: "", discovery: unavailable });
    expect(state?.kind).toBe("unavailable");
    expect(state?.hint).toBe("No discovery helper is installed");
    expect(state?.actions).toEqual(["connect"]);
  });
});

describe("server share view after a failed or cancelled enumeration", () => {
  it("keeps every known share, marks the listing incomplete and offers retry and manual entry", () => {
    const failed = server({ browse: { request_id: 4, truncated: false, pending: false, error: "Sign-in was cancelled." } });
    const state = shareViewState(failed, snapshot({ servers: [failed] }), "");

    expect(state.shares.map((item) => item.share)).toEqual(["multimedia", "storage"]);
    expect(state.error).toBe("Sign-in was cancelled.");
    expect(state.incomplete).toBe(true);
    expect(state.emptySuccess).toBe(false);
    expect(state.retryEnabled).toBe(true);
    expect(state.manualEntryEnabled).toBe(true);
    expect(state.rowMenusEnabled).toBe(true);
  });

  it("never calls a failed browse with nothing retained a successful empty listing", () => {
    // The discriminating case: no known shares *and* a failure. Only the
    // failure tells these apart, so a rule that looks at the count alone
    // would invent "this server has no shares" out of a cancelled sign-in.
    const failedEmpty = server({
      shares: [],
      browse: { request_id: 7, truncated: false, pending: false, error: "Sign-in was cancelled." },
    });
    const state = shareViewState(failedEmpty, snapshot({ servers: [failedEmpty] }), "");

    expect(state.emptySuccess).toBe(false);
    expect(state.incomplete).toBe(true);
    expect(state.error).toBe("Sign-in was cancelled.");
  });

  it("only reports a successful empty listing when the browse actually succeeded with none", () => {
    const none = server({ shares: [], browse: { request_id: 5, truncated: false, pending: false, error: null } });
    const state = shareViewState(none, snapshot({ servers: [none] }), "");

    expect(state.emptySuccess).toBe(true);
    expect(state.incomplete).toBe(false);
  });

  it("does not call a still-running browse an empty result", () => {
    const running = server({ shares: [], browse: { request_id: 6, truncated: false, pending: true, error: null } });
    const state = shareViewState(running, snapshot({ servers: [running] }), "");

    expect(state.pending).toBe(true);
    expect(state.emptySuccess).toBe(false);
    expect(state.retryEnabled).toBe(false);
  });

  it("disables Refresh with the platform's own reason when browsing is unsupported", () => {
    const state = shareViewState(server(), snapshot({ browse_supported: false, browse_reason: "No SMB client is installed" }), "");

    expect(state.retryEnabled).toBe(false);
    expect(state.retryReason).toBe("No SMB client is installed");
    // Manual entry is the way through; it must survive an unsupported browse.
    expect(state.manualEntryEnabled).toBe(true);
    expect(state.rowMenusEnabled).toBe(true);
  });

  it("filters the retained shares without pretending to search outside them", () => {
    const state = shareViewState(server(), snapshot(), "stor");
    expect(state.shares.map((item) => item.share)).toEqual(["storage"]);
    expect(state.filtered).toBe(true);
  });
});

describe("unsupported services", () => {
  it("explains the platform reason and offers only Copy address", () => {
    const webdav = row({
      protocol: "external",
      share: null,
      address: "webdav://files.example.test:443",
      capabilities: {
        browsable_server: false, connect_supported: false, disconnect_supported: false,
        reason: "Use external client; Quickthorn does not open this service",
      },
    });
    const detail = unsupportedRowDetail(webdav);

    expect(detail).not.toBeNull();
    expect(detail?.title).toBe("WebDAV is not supported in Quickthorn");
    expect(detail?.reason).toBe("Use external client; Quickthorn does not open this service");
    expect(detail?.address).toBe("webdav://files.example.test:443");
    expect(detail?.actions).toEqual(["copy-address"]);
  });

  it("has no unsupported detail for an endpoint Quickthorn can actually reach", () => {
    expect(unsupportedRowDetail(row())).toBeNull();
    expect(unsupportedRowDetail(row({
      protocol: "sftp", address: "sftp://devbox.local:22",
      capabilities: { browsable_server: false, connect_supported: true, disconnect_supported: false, reason: null },
    }))).toBeNull();
  });
});

describe("the pane renders these states rather than re-deriving them", () => {
  const panel = readFileSync(new URL("./CataloguePanel.tsx", import.meta.url), "utf8");

  it("uses the combined results for first use and retains share and unsupported recovery", () => {
    expect(panel).toContain("rows().length === 0 && !filterText().trim()");
    expect(panel).toContain("shareViewState(server(), shares(), routeFilter())");
    expect(panel).toContain("unsupportedRowDetail(row())");
    expect(panel).toContain('data-testid="catalogue-empty"');
    // Retry and manual entry come from the capability answer, not a guess.
    expect(panel).toContain("disabled={!shareView().retryEnabled}");
    expect(panel).toContain('title={shareView().retryReason ?? "Refresh shares"}');
    expect(panel).toContain('data-testid="catalogue-share-retry"');
  });

  it("keeps the row menus on a failed enumeration instead of removing them", () => {
    // The share table and its per-row menu are rendered unconditionally; only
    // the notice above them reacts to the failure.
    const shareTable = panel.slice(panel.indexOf('data-testid="catalogue-share-retry"'));
    expect(shareTable).toContain("items={shareMenuItems(share)}");
    expect(shareTable).not.toContain("shareView().error == null &&");
  });
});


describe("the pending marker has exactly one reader", () => {
  it("shareViewState derives Loading from the shared isServerBrowsing helper", () => {
    const model = readFileSync(new URL("./cataloguePanel.ts", import.meta.url), "utf8");
    const networkShares = readFileSync(new URL("../overlays/networkShares.ts", import.meta.url), "utf8");
    // Two copies of "is this browsing?" is one copy too many: the rule lives
    // beside the projection it reads, and this is its only production caller.
    expect(model).toContain("isServerBrowsing(snapshot, server.host)");
    expect(networkShares).toContain("browse?.pending === true");
    expect(model).not.toContain('server?.browse?.pending === true');
  });
});

describe("details panels are separate states", () => {
  const panel = readFileSync(new URL("./CataloguePanel.tsx", import.meta.url), "utf8");

  it("keeps the unsupported row detail apart from the partial-discovery Details toggle", () => {
    // One shared boolean made opening a row's details also expand the
    // discovery error list, and closing either closed both.
    expect(panel).toContain("const [detailId, setDetailId] = createSignal<string | null>(null)");
    expect(panel).toContain("const [errorsOpen, setErrorsOpen] = createSignal(false)");
    expect(panel).not.toContain("setDetailsOpen");
    expect(panel).toContain('data-testid="catalogue-partial-details"');
    expect(panel).toContain("setErrorsOpen((open) => !open)");
  });

  it("lets Escape close whichever one is open, innermost first", () => {
    const handler = panel.slice(panel.indexOf("function onKeyDown"), panel.indexOf("function RowMenu"));
    expect(handler.indexOf('menuId() != null')).toBeLessThan(handler.indexOf("detailId() != null"));
    expect(handler).toContain('event.key === "Escape" && detailId() != null');
    expect(handler).toContain("setDetailId(null)");
    expect(handler).toContain('event.key === "Escape" && errorsOpen()');
    expect(handler).toContain("setErrorsOpen(false)");
  });
});


describe("the Nearby footer counts what discovery observed", () => {
  const nearby = (observation: CatalogueRow["observation"], id: string) => row({ id, observation });
  const complete: DiscoveryPresentation = { kind: "complete", text: "Discovery complete", detail: "", errors: [] };
  const empty: DiscoveryPresentation = {
    kind: "empty", text: "No servers found nearby",
    detail: "You can still connect using a server address.", errors: [],
  };

  it("splits found from previously seen, from the rows' own observation", () => {
    expect(nearbyFooter(
      [nearby("found_nearby", "a"), nearby("found_nearby", "b"), nearby("previously_seen", "c")],
      complete,
    )).toBe("2 found · 1 previously seen");
  });

  it("counts services plainly when discovery saw every one of them this round", () => {
    expect(nearbyFooter([nearby("found_nearby", "a"), nearby("found_nearby", "b"), nearby("found_nearby", "c")], complete))
      .toBe("3 services");
  });

  it("names the finished round when it found nothing at all", () => {
    expect(nearbyFooter([], empty)).toBe("Discovery complete · 0 servers");
  });

  it("invents no number while a round is still running", () => {
    const looking: DiscoveryPresentation = { kind: "looking", text: "Looking for servers…", detail: "", errors: [] };
    expect(nearbyFooter([nearby("found_nearby", "a")], looking)).toBe("1 service");
  });
});
