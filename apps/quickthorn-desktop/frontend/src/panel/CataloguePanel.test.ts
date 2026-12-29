/**
 * Catalogue route orchestration (workspace-network-browser task 5.2).
 *
 * Node environment, like the rest of `src/panel`: the controller is a pure
 * unit that reads `Query::NetworkCatalogue` / `Query::DiscoveryStatus` through
 * an injected reader and issues every mutation through a real
 * `CoreCommandGateway` wired to a recording sender. Presentation is asserted
 * on the projection it publishes, not on a simulated DOM.
 */
import { describe, expect, it } from "vitest";

import { CoreCommandGateway } from "../coreCommandGateway";
import { CoreError } from "../coreError";
import { ambiguousMountCandidates } from "../overlays/mountChoice";
import type {
  ApiError,
  CatalogueMount,
  CatalogueResult,
  CatalogueRow,
  Command,
  DiscoveryStatusSnapshot,
  Query,
  QueryResult,
} from "../generated/api";
import type { OpenAttempt } from "../generated/api";
import {
  catalogueRowAriaLabel,
  catalogueRowGlyph,
  catalogueTypeHeading,
  catalogueRowSecondary,
  catalogueRowState,
  catalogueTypeLabel,
  createCatalogueController,
  discoveryPresentation,
  moveCatalogueCursor,
  resolveCatalogueCursor,
  type CatalogueProjection,
} from "./cataloguePanel";

function mount(overrides: Partial<CatalogueMount> = {}): CatalogueMount {
  return {
    label: "Multimedia · Desktop session",
    location_id: "loc:smb:session",
    root: "/run/user/1000/gvfs/smb-share:server=atheneum.local,share=multimedia",
    disconnect_supported: true,
    disconnect_reason: null,
    ...overrides,
  };
}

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
    capabilities: {
      browsable_server: true,
      connect_supported: false,
      disconnect_supported: false,
      reason: null,
    },
    ...overrides,
  };
}

function windowOf(rows: CatalogueRow[], overrides: Partial<Extract<CatalogueResult, { status: "window" }>> = {}) {
  return {
    status: "window" as const,
    view: "saved_connected" as const,
    rows,
    offset: 0,
    generation: 7,
    retained_total: rows.length,
    matched_total: rows.length,
    truncated: false,
    ...overrides,
  };
}

function idleDiscovery(overrides: Partial<DiscoveryStatusSnapshot> = {}): DiscoveryStatusSnapshot {
  return {
    status: { state: "idle" },
    observations: [],
    round: 0,
    truncated: false,
    completion: null,
    ...overrides,
  };
}

interface Harness {
  commands: Command[];
  queries: Query[];
  projections: CatalogueProjection[];
  controller: ReturnType<typeof createCatalogueController>;
}

function harness(options: {
  catalogue?: (query: Query) => CatalogueResult;
  discovery?: () => DiscoveryStatusSnapshot;
  subscriber?: number;
  readOutcomes?: () => Promise<OpenAttempt[]>;
}): Harness {
  const commands: Command[] = [];
  const queries: Query[] = [];
  const projections: CatalogueProjection[] = [];
  const gateway = new CoreCommandGateway(async (command) => {
    commands.push(command);
    return null;
  });
  const queryCore = async (value: Query): Promise<QueryResult> => {
    queries.push(value);
    if (typeof value !== "string" && "NetworkCatalogue" in value) {
      return { NetworkCatalogue: options.catalogue?.(value) ?? windowOf([]) };
    }
    if (typeof value !== "string" && "DiscoveryStatus" in value) {
      return { DiscoveryStatus: options.discovery?.() ?? idleDiscovery() };
    }
    throw new Error(`unexpected query ${JSON.stringify(value)}`);
  };
  const controller = createCatalogueController({
    pane: "right",
    subscriber: options.subscriber ?? 41,
    queryCore,
    commandGateway: gateway,
    publish: (projection) => projections.push(projection),
    readOutcomes: options.readOutcomes,
    wait: async () => undefined,
  });
  return { commands, queries, projections, controller };
}

describe("catalogue row presentation", () => {
  it("reads one short state per row from independent facts, never an inferred Online", () => {
    const connected = row({ mounts: [mount()] });
    const savedIdle = row({ id: "ep:smb:atheneum.local/storage", share: "storage", saved_nicknames: ["Storage"] });
    const nearby = row({ id: "ep:smb:studio.local", share: null, observation: "found_nearby" });
    const stale = row({ id: "ep:smb:old.local", share: null, observation: "previously_seen" });

    expect(catalogueRowState(connected).text).toBe("Connected");
    expect(catalogueRowState(savedIdle).text).toBe("Not connected");
    expect(catalogueRowState(nearby).text).toBe("Found nearby");
    expect(catalogueRowState(stale).text).toBe("Previously seen");
    for (const value of [connected, savedIdle, nearby, stale]) {
      expect(catalogueRowState(value).text).not.toBe("Online");
      // The dot always has a text label; state never depends on colour alone.
      expect(catalogueRowState(value).text.length).toBeGreaterThan(0);
    }
  });

  it("keeps a mounted endpoint Connected even when discovery stopped advertising it", () => {
    expect(catalogueRowState(row({ mounts: [mount()], observation: "not_observed" })).text).toBe("Connected");
  });

  it("names the type from the core protocol and the core-built address scheme", () => {
    expect(catalogueTypeLabel(row())).toBe("SMB");
    expect(catalogueTypeLabel(row({ protocol: "sftp", address: "sftp://devbox.local:22" }))).toBe("SFTP");
    expect(catalogueTypeLabel(row({ protocol: "os_mount", address: "nfs://archive.local:2049" }))).toBe("NFS");
    expect(catalogueTypeLabel(row({ protocol: "external", address: "webdav://files.example.test:443" }))).toBe("WebDAV");
  });

  it("puts host and exact share on the second line and the canonical address only in details", () => {
    expect(catalogueRowSecondary(row())).toBe("atheneum.local/multimedia");
    expect(catalogueRowSecondary(row({ share: null }))).toBe("atheneum.local");
    expect(catalogueRowSecondary(row())).not.toContain("smb://");
  });

  it("carries the full untruncated name, type and state in the accessible name", () => {
    const long = row({ label: "Long-named multimedia archive on the studio network" });
    expect(catalogueRowAriaLabel(long)).toBe(
      "Long-named multimedia archive on the studio network, SMB, atheneum.local/multimedia, Not connected",
    );
  });
});

describe("discovery presentation", () => {
  it("tells Looking, successful empty, partial and unavailable apart", () => {
    expect(discoveryPresentation(idleDiscovery({ status: { state: "looking", since_ms: 10 } })).kind).toBe("looking");

    const empty = discoveryPresentation(idleDiscovery({ status: { state: "complete", at_ms: 20, empty: true }, round: 1 }));
    expect(empty.kind).toBe("empty");
    expect(empty.text).toBe("No servers found nearby");
    expect(`${empty.text} ${empty.detail}`.toLowerCase()).not.toContain("offline");

    const partial = discoveryPresentation(idleDiscovery({
      status: { state: "partial", at_ms: 30, errors: [{ service_type: "_smb._tcp", reason: "helper refused" }] },
      round: 2,
    }));
    expect(partial.kind).toBe("partial");
    expect(partial.errors.map((error) => error.reason)).toEqual(["helper refused"]);

    const unavailable = discoveryPresentation(idleDiscovery({
      status: { state: "unavailable", at_ms: 40, reason: "No discovery helper is installed" },
      round: 3,
    }));
    expect(unavailable.kind).toBe("unavailable");
    expect(unavailable.detail).toBe("No discovery helper is installed");

    expect(discoveryPresentation(idleDiscovery({ status: { state: "complete", at_ms: 50, empty: false }, round: 4 })).kind)
      .toBe("complete");
  });
});

describe("catalogue cursor identity", () => {
  const rows = [row({ id: "a" }), row({ id: "b" }), row({ id: "c" })];

  it("moves by stable row id, clamping at both ends", () => {
    expect(moveCatalogueCursor(rows, "a", 1)).toBe("b");
    expect(moveCatalogueCursor(rows, "c", 1)).toBe("c");
    expect(moveCatalogueCursor(rows, "b", -1)).toBe("a");
    expect(moveCatalogueCursor(rows, null, 1)).toBe("a");
  });

  it("keeps the same endpoint across a refresh that reorders rows", () => {
    const reordered = [row({ id: "c" }), row({ id: "a" }), row({ id: "b" })];
    expect(resolveCatalogueCursor(reordered, "b", 1)).toBe("b");
  });

  it("falls back to the same position when the cursor's endpoint disappeared", () => {
    expect(resolveCatalogueCursor([row({ id: "a" }), row({ id: "c" })], "b", 1)).toBe("c");
    expect(resolveCatalogueCursor([], "b", 1)).toBeNull();
  });
});

describe("catalogue controller", () => {
  it("reads the bounded window for the route's own view and filter", async () => {
    const seen = harness({ catalogue: () => windowOf([row(), row({ id: "ep:smb:atheneum.local/storage" })]) });
    await seen.controller.refresh({ kind: "network", view: "nearby", filter: "atl", cursor: null });

    expect(seen.queries).toEqual([
      { NetworkCatalogue: { view: "nearby", query: { filter: "atl", offset: 0 } } },
    ]);
    expect(seen.projections.at(-1)?.rows.map((item) => item.id)).toEqual([
      "ep:smb:atheneum.local/multimedia",
      "ep:smb:atheneum.local/storage",
    ]);
    expect(seen.projections.at(-1)?.generation).toBe(7);
  });

  it("re-anchors on a stale generation instead of mixing incompatible pages", async () => {
    let answered = 0;
    const seen = harness({
      catalogue: () => (answered++ === 0
        ? { status: "re_anchor", generation: 99 }
        : windowOf([row({ id: "fresh" })], { generation: 99 })),
    });
    await seen.controller.refresh({ kind: "network", view: "saved_connected", filter: "", cursor: null }, 7);

    expect(seen.queries).toHaveLength(2);
    expect(seen.queries[0]).toEqual({
      NetworkCatalogue: { view: "saved_connected", query: { filter: "", offset: 0, generation: 7 } },
    });
    expect(seen.queries[1]).toEqual({
      NetworkCatalogue: { view: "saved_connected", query: { filter: "", offset: 0, generation: 99 } },
    });
    expect(seen.projections.at(-1)?.rows.map((item) => item.id)).toEqual(["fresh"]);
  });

  it("switches the two-tab control through the typed route, keeping the filter", async () => {
    const seen = harness({});
    await seen.controller.selectView("nearby", { kind: "network", view: "saved_connected", filter: "stor", cursor: "b" });

    expect(seen.commands).toEqual([
      { NavigateRoute: { pane: "right", route: { kind: "network", view: "nearby", filter: "stor", cursor: "b" } } },
    ]);
  });

  it("commits the filter on the route and restarts paging at the first row", async () => {
    const seen = harness({});
    await seen.controller.commitFilter("multi", { kind: "network", view: "nearby", filter: "", cursor: "b" });

    expect(seen.commands).toEqual([
      { NavigateRoute: { pane: "right", route: { kind: "network", view: "nearby", filter: "multi", cursor: "b" } } },
    ]);
  });

  it("records the cursor by stable row id", async () => {
    const seen = harness({});
    await seen.controller.setCursor("ep:smb:atheneum.local/storage");

    expect(seen.commands).toEqual([
      { SetCatalogueCursor: { pane: "right", cursor: "ep:smb:atheneum.local/storage" } },
    ]);
  });

  it("coalesces Refresh and abandons only this view's interest on Stop search", async () => {
    const seen = harness({ subscriber: 12 });
    await Promise.all([seen.controller.refreshDiscovery(), seen.controller.refreshDiscovery()]);
    await seen.controller.stopDiscovery();

    expect(seen.commands).toEqual([
      { Execute: { id: "locations.refresh_discovery", args: { subscriber: 12 } } },
      { Execute: { id: "locations.stop_discovery", args: { subscriber: 12 } } },
    ]);
  });

  it("opens the one mount of a connected endpoint in the invoking pane", async () => {
    const seen = harness({});
    await expect(seen.controller.activate(row({ mounts: [mount({ location_id: "loc:smb:only" })] })))
      .resolves.toEqual({ kind: "opened" });

    expect(seen.commands).toEqual([
      { Execute: { id: "locations.open", args: { id: "loc:smb:only", pane: "right" } } },
    ]);
  });

  it("asks for an explicit choice when the endpoint has more than one mount", async () => {
    const seen = harness({});
    const candidates = [mount({ location_id: "loc:a" }), mount({ location_id: "loc:b", label: "Multimedia · System mount" })];

    await expect(seen.controller.activate(row({ mounts: candidates })))
      .resolves.toEqual({ kind: "choose-mount", candidates });
    expect(seen.commands).toEqual([]);
  });

  it("drills a browsable SMB server into its typed Server route", async () => {
    const seen = harness({});
    await expect(seen.controller.activate(row({ id: "ep:smb:atheneum.local", share: null, observation: "found_nearby" })))
      .resolves.toEqual({ kind: "navigated" });

    expect(seen.commands).toEqual([
      { NavigateRoute: { pane: "right", route: { kind: "server", host: "atheneum.local", filter: "", cursor: null } } },
    ]);
  });

  it("never offers Connect for an unsupported protocol and states the platform reason", async () => {
    const seen = harness({});
    const webdav = row({
      id: "ep:external:files.example.test:443",
      protocol: "external",
      share: null,
      address: "webdav://files.example.test:443",
      capabilities: {
        browsable_server: false,
        connect_supported: false,
        disconnect_supported: false,
        reason: "Use external client; Quickthorn does not open this service",
      },
    });

    await expect(seen.controller.activate(webdav)).resolves.toEqual({
      kind: "unsupported",
      reason: "Use external client; Quickthorn does not open this service",
      address: "webdav://files.example.test:443",
    });
    expect(seen.commands).toEqual([]);
  });

  it("refuses a second activation while one is still in flight", async () => {
    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    const commands: Command[] = [];
    const gateway = new CoreCommandGateway(async (command) => {
      commands.push(command);
      await gate;
      return null;
    });
    const controller = createCatalogueController({
      pane: "left",
      subscriber: 3,
      queryCore: async () => ({ NetworkCatalogue: windowOf([]) }),
      commandGateway: gateway,
      publish: () => undefined,
    });

    const first = controller.activate(row({ id: "one", mounts: [mount({ location_id: "loc:one" })] }));
    const second = await controller.activate(row({ id: "two", mounts: [mount({ location_id: "loc:two" })] }));
    release();
    await first;

    expect(second).toEqual({ kind: "busy" });
    expect(commands).toEqual([
      { Execute: { id: "locations.open", args: { id: "loc:one", pane: "left" } } },
    ]);
  });
});

describe("opening a share from the Server route", () => {
  const attempt = (error?: string): OpenAttempt => ({
    host: "atheneum.local",
    share: "storage",
    pane: "right",
    tab: 1,
    navigated: error == null,
    ...(error == null ? {} : { error }),
  });

  it("waits for the operating system's answer before reporting the share opened", async () => {
    let answered = false;
    const seen = harness({
      readOutcomes: async () => {
        // The command returns as soon as core accepts it; the OS mount runs
        // off the workspace lock, so the answer arrives on a later read.
        if (!answered) { answered = true; return []; }
        return [attempt()];
      },
    });

    await expect(seen.controller.openShare("atheneum.local", "storage")).resolves.toEqual({ kind: "opened" });
    expect(seen.commands).toEqual([
      { Execute: { id: "locations.open_smb_assist", args: { host: "atheneum.local", share: "storage", pane: "right" } } },
    ]);
  });

  it("raises the operating system's own refusal instead of reporting success", async () => {
    const seen = harness({ readOutcomes: async () => [attempt("Sign-in was cancelled.")] });

    await expect(seen.controller.openShare("atheneum.local", "storage"))
      .rejects.toThrow("Sign-in was cancelled.");
    expect(seen.commands).toEqual([
      { Execute: { id: "locations.open_smb_assist", args: { host: "atheneum.local", share: "storage", pane: "right" } } },
    ]);
  });

  it("claims only the outcome addressed to its own pane", async () => {
    const seen = harness({ readOutcomes: async () => [{ ...attempt("left pane refusal"), pane: "left" }, attempt()] });
    await expect(seen.controller.openShare("atheneum.local", "storage")).resolves.toEqual({ kind: "opened" });
  });

  it("never synthesises a mount candidate — core's own refusal carries them", async () => {
    const candidates = [mount({ location_id: "loc:a", root: "/run/user/1000/gvfs/a" }), mount({ location_id: "loc:b", root: "/mnt/b" })];
    const commands: Command[] = [];
    const gateway = new CoreCommandGateway(async (command) => {
      commands.push(command);
      throw new CoreError({
        kind: { AmbiguousMount: { candidates } },
        reason: "This share is mounted more than once.",
        target: "smb://atheneum.local/storage",
        action: "Choose a mount",
      } as ApiError);
    });
    const controller = createCatalogueController({
      pane: "left",
      subscriber: 9,
      queryCore: async () => ({ NetworkCatalogue: windowOf([]) }),
      commandGateway: gateway,
      publish: () => undefined,
      readOutcomes: async () => [],
      wait: async () => undefined,
    });

    await expect(controller.openShare("atheneum.local", "storage")).rejects.toSatisfy(
      (error: unknown) => ambiguousMountCandidates(error) === candidates,
    );
    // One typed open, and not one invented `CatalogueMount` anywhere.
    expect(commands).toEqual([
      { Execute: { id: "locations.open_smb_assist", args: { host: "atheneum.local", share: "storage", pane: "left" } } },
    ]);
  });
});

describe("the filter is committed, not typed into history", () => {
  it("does not navigate while the draft is still being typed", async () => {
    const seen = harness({});
    const route = { kind: "network", view: "nearby", filter: "", cursor: null } as const;

    seen.controller.draftFilter("m");
    seen.controller.draftFilter("mu");
    seen.controller.draftFilter("mul");
    expect(seen.commands).toEqual([]);

    await seen.controller.commitFilter("mul", route);
    expect(seen.commands).toEqual([
      { NavigateRoute: { pane: "right", route: { kind: "network", view: "nearby", filter: "mul", cursor: null } } },
    ]);
  });

  it("commits nothing when the draft already matches the committed route", async () => {
    const seen = harness({});
    await seen.controller.commitFilter("same", { kind: "network", view: "nearby", filter: "same", cursor: null });
    expect(seen.commands).toEqual([]);
  });
});

describe("the controller survives destructuring", () => {
  it("keeps activate() working when its methods are pulled off the object", async () => {
    const seen = harness({});
    const { activate } = seen.controller;

    await expect(activate(row({ mounts: [mount({ location_id: "loc:only" })] }))).resolves.toEqual({ kind: "opened" });
    expect(seen.commands).toEqual([
      { Execute: { id: "locations.open", args: { id: "loc:only", pane: "right" } } },
    ]);
  });
});

describe("Browse server stays reachable from a mounted share", () => {
  it("navigates to the server route even when the endpoint is already mounted", async () => {
    const seen = harness({});
    const mounted = row({ mounts: [mount({ location_id: "loc:mounted" })], saved_nicknames: ["Storage"] });

    await seen.controller.browseServer(mounted.host);

    // NETWORKING: an SMB server remains reachable through a share's Browse
    // server action even while its shares are mounted.
    expect(seen.commands).toEqual([
      { NavigateRoute: { pane: "right", route: { kind: "server", host: "atheneum.local", filter: "", cursor: null } } },
    ]);
  });
});

describe("endpoint rows use the shared provider glyph vocabulary", () => {
  it("distinguishes storage, servers and computers with shared artwork", () => {
    expect(catalogueRowGlyph(row({ share: null }))).toBe("Network");
    expect(catalogueRowGlyph(row({ share: "storage" }))).toBe("Sftp");
    expect(catalogueRowGlyph(row({ protocol: "sftp" }))).toBe("System");
    expect(catalogueRowGlyph(row({ protocol: "os_mount" }))).toBe("Network");
    // Quickthorn does not speak this one, and the vocabulary has a kind for that.
    expect(catalogueRowGlyph(row({ protocol: "external" }))).toBe("Unknown");
  });
});

describe("the Nearby column header names the protocol", () => {
  it("says Type on Saved & connected and Protocol on Nearby", () => {
    expect(catalogueTypeHeading("saved_connected")).toBe("Type");
    expect(catalogueTypeHeading("nearby")).toBe("Protocol");
  });
});
