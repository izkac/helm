import { beforeEach, describe, expect, it, vi } from "vitest";

import type {
  ConnectionInfo,
  DiscoveredLocationCandidate,
  DiscoveredLocations,
  LocationInfo,
} from "../generated/api";

const queryMock = vi.fn();
const executeMock = vi.fn();
vi.mock("../api", () => ({
  query: (...args: unknown[]) => queryMock(...args),
}));
vi.mock("../coreCommandGateway", () => ({
  execute: (...args: unknown[]) => executeMock(...args),
}));

const subject = await import("./locations") as unknown as Record<string, unknown>;

function requiredFunction<T extends (...args: never[]) => unknown>(name: string): T | null {
  const candidate = subject[name];
  expect(candidate, `${name} must be exported`).toBeTypeOf("function");
  return typeof candidate === "function" ? candidate as T : null;
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((accept) => {
    resolve = accept;
  });
  return { promise, resolve };
}

const location = (overrides: Partial<LocationInfo> = {}): LocationInfo => ({
  availability: "Available",
  id: "local-root",
  kind: "Local",
  label: "Local disk",
  root: "/",
  ...overrides,
});

const connection = (overrides: Partial<ConnectionInfo> = {}): ConnectionInfo => ({
  auto_reconnect: false,
  availability: "Unknown",
  connected: false,
  credential_present: false,
  host: "saved.test",
  id: "c-fixture-saved-box",
  kind: "sftp",
  location_id: "saved-box",
  nickname: "Saved box",
  port: 22,
  remote_root: null,
  username: "me",
  ...overrides,
});

const candidate = (
  overrides: Partial<DiscoveredLocationCandidate> = {},
): DiscoveredLocationCandidate => ({
  hint: "Connect with SFTP",
  host: "build-box.local.",
  instance_name: "Build Box",
  kind: "sftp",
  location_id: null,
  port: 2222,
  service_type: "_sftp-ssh._tcp.local.",
  ...overrides,
});

beforeEach(() => {
  queryMock.mockReset();
  executeMock.mockReset();
  executeMock.mockResolvedValue(null);
});

describe("locations discovery loading", () => {
  it("publishes mounted and saved rows before the cached discovery query resolves", async () => {
    const loadLocationMenuFlow = requiredFunction<(
      sink: {
        onBase: (items: unknown[]) => void;
      },
      discovery: { refresh: () => Promise<void>; dispose: () => void },
    ) => Promise<void>>("loadLocationMenuFlow");
    const createDiscoverySnapshotRefresh = requiredFunction<(
      publish: (snapshot: DiscoveredLocations) => void,
      reject: (error: unknown) => void,
    ) => { refresh: () => Promise<void>; dispose: () => void }>("createDiscoverySnapshotRefresh");
    if (!loadLocationMenuFlow || !createDiscoverySnapshotRefresh) return;

    const discovery = deferred<{ DiscoveredLocations: DiscoveredLocations }>();
    const mounted = [location()];
    const saved = [connection()];
    const snapshot: DiscoveredLocations = { candidates: [candidate()], errors: [] };
    queryMock
      .mockResolvedValueOnce({ Locations: mounted })
      .mockResolvedValueOnce({ Connections: saved })
      .mockReturnValueOnce(discovery.promise);
    const published: Array<{ kind: string; value: unknown }> = [];

    const refresh = createDiscoverySnapshotRefresh(
      (value) => published.push({ kind: "discovered", value }),
      vi.fn(),
    );
    const loading = loadLocationMenuFlow({
      onBase: (items) => published.push({ kind: "base", value: items }),
    }, refresh);
    await vi.waitFor(() => {
      expect(queryMock).toHaveBeenCalledWith("DiscoveredLocations");
    });

    expect(executeMock).toHaveBeenNthCalledWith(1, "locations.list", { refresh: true });
    expect(executeMock).not.toHaveBeenCalledWith("locations.discover", {});
    expect(published.map((entry) => entry.kind)).toEqual(["base"]);
    expect((published[0]!.value as Array<{ label: string }>).map((item) => item.label)).toEqual([
      ...mounted.map((item) => item.label),
      ...saved.map((item) => item.nickname),
    ]);
    discovery.resolve({ DiscoveredLocations: snapshot });
    await loading;

    expect(queryMock).toHaveBeenLastCalledWith("DiscoveredLocations");
    expect(published.at(-1)).toEqual({ kind: "discovered", value: snapshot });
  });

  it("keeps the newest revision when an older cached query resolves late", async () => {
    const createDiscoverySnapshotRefresh = requiredFunction<(
      publish: (snapshot: DiscoveredLocations) => void,
      reject: (error: unknown) => void,
      load: () => Promise<DiscoveredLocations>,
    ) => { refresh: () => Promise<void>; dispose: () => void }>("createDiscoverySnapshotRefresh");
    if (!createDiscoverySnapshotRefresh) return;

    const first = deferred<DiscoveredLocations>();
    const second = deferred<DiscoveredLocations>();
    const afterDispose = deferred<DiscoveredLocations>();
    const load = vi.fn()
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise)
      .mockReturnValueOnce(afterDispose.promise);
    const published: DiscoveredLocations[] = [];
    const rejected: unknown[] = [];
    const refresh = createDiscoverySnapshotRefresh(
      (snapshot) => published.push(snapshot),
      (error) => rejected.push(error),
      load,
    );

    const older = refresh.refresh();
    const newer = refresh.refresh();
    second.resolve({ candidates: [], errors: [] });
    await newer;
    first.resolve({ candidates: [candidate()], errors: [] });
    await older;

    expect(published).toEqual([{ candidates: [], errors: [] }]);
    expect(rejected).toEqual([]);
    const disposedRequest = refresh.refresh();
    refresh.dispose();
    afterDispose.resolve({ candidates: [candidate({ instance_name: "Disposed" })], errors: [] });
    await disposedRequest;
    expect(published).toEqual([{ candidates: [], errors: [] }]);
  });

  it("replaces candidates and partial errors as one complete snapshot", async () => {
    const createDiscoverySnapshotRefresh = requiredFunction<(
      publish: (snapshot: DiscoveredLocations) => void,
      reject: (error: unknown) => void,
      load: () => Promise<DiscoveredLocations>,
    ) => { refresh: () => Promise<void>; dispose: () => void }>("createDiscoverySnapshotRefresh");
    if (!createDiscoverySnapshotRefresh) return;

    const snapshots: DiscoveredLocations[] = [
      { candidates: [candidate()], errors: [] },
      {
        candidates: [candidate({ host: "replacement.local.", instance_name: "Replacement" })],
        errors: [{ service_type: "_smb._tcp.local.", reason: "browse refused" }],
      },
    ];
    const published: DiscoveredLocations[] = [];
    const refresh = createDiscoverySnapshotRefresh(
      (snapshot) => published.push(snapshot),
      vi.fn(),
      vi.fn()
        .mockResolvedValueOnce(snapshots[0])
        .mockResolvedValueOnce(snapshots[1]),
    );

    await refresh.refresh();
    await refresh.refresh();

    expect(published).toEqual(snapshots);
    expect(published.at(-1)?.candidates.map((value) => value.instance_name)).toEqual(["Replacement"]);
    expect(published.at(-1)?.errors).toEqual(snapshots[1]!.errors);
  });
});

describe("discovered sections and filtering", () => {
  it("keeps successful candidates beside partial errors and sorts Discovered last", () => {
    const toDiscoveredLocationItems = requiredFunction<(values: DiscoveredLocationCandidate[]) => unknown[]>(
      "toDiscoveredLocationItems",
    );
    const groupLocationItems = requiredFunction<(values: unknown[]) => Array<{ title: string; items: unknown[] }>>(
      "groupLocationItems",
    );
    if (!toDiscoveredLocationItems || !groupLocationItems) return;

    const snapshot: DiscoveredLocations = {
      candidates: [
        candidate(),
        candidate({
          host: "nas.local.",
          instance_name: "Office NAS",
          kind: "smb",
          location_id: "network-nas",
          port: 445,
          service_type: "_smb._tcp.local.",
        }),
      ],
      errors: [{ service_type: "_smb._tcp.local.", reason: "browse refused" }],
    };
    const discovered = toDiscoveredLocationItems(snapshot.candidates);
    const sections = groupLocationItems([
      ...discovered,
      {
        action: "open",
        actionCopy: "Open",
        availability: "Available",
        availabilityCopy: "Available",
        availableBytes: null,
        capacityCopy: "Space unknown",
        kind: "System",
        label: "Home",
        locationId: "home",
        locationIdForOpen: "home",
        root: "/home/me",
        totalBytes: null,
        usedRatio: null,
      },
    ]);

    expect(discovered).toHaveLength(snapshot.candidates.length);
    expect(snapshot.errors).toEqual([
      { service_type: "_smb._tcp.local.", reason: "browse refused" },
    ]);
    expect(sections.map((section) => section.title)).toEqual(["System", "Discovered"]);
    expect(sections.at(-1)?.items).toEqual(discovered);
  });

  it("matches candidate label, host, service type, and decimal port", () => {
    const toDiscoveredLocationItems = requiredFunction<(values: DiscoveredLocationCandidate[]) => unknown[]>(
      "toDiscoveredLocationItems",
    );
    const filterLocationItems = requiredFunction<(values: unknown[], needle: string) => unknown[]>(
      "filterLocationItems",
    );
    if (!toDiscoveredLocationItems || !filterLocationItems) return;

    const fixtures = [
      candidate(),
      candidate({
        host: "archive.lan.",
        instance_name: "Records Vault",
        kind: "smb",
        port: 1445,
        service_type: "_smb._tcp.local.",
      }),
    ];
    const items = toDiscoveredLocationItems(fixtures);

    for (const needle of ["records vault", "ARCHIVE.LAN", "_SMB._TCP", String(fixtures[1]!.port)]) {
      expect(filterLocationItems(items, needle)).toEqual([items[1]]);
    }
    expect(filterLocationItems(items, String(fixtures[0]!.port))).toEqual([items[0]]);
  });
});

describe("discovered candidate activation", () => {
  it("returns only a secret-free SFTP network-location draft", async () => {
    const toDiscoveredLocationItems = requiredFunction<(values: DiscoveredLocationCandidate[]) => unknown[]>(
      "toDiscoveredLocationItems",
    );
    const activateLocationItem = requiredFunction<(item: unknown, pane: "left" | "right") => Promise<unknown>>(
      "activateLocationItem",
    );
    if (!toDiscoveredLocationItems || !activateLocationItem) return;

    const fixture = candidate();
    const [item] = toDiscoveredLocationItems([fixture]);
    const outcome = await activateLocationItem(item, "right") as {
      kind: string;
      draft: Record<string, unknown>;
    };

    expect(outcome).toEqual({
      kind: "network-location",
      draft: {
        auto_reconnect: false,
        host: fixture.host,
        nickname: fixture.instance_name,
        port: fixture.port,
        remote_root: "/",
        type: "sftp",
        username: "",
      },
    });
    expect(outcome.draft).not.toHaveProperty("password");
    expect(executeMock).not.toHaveBeenCalled();
  });

  it("opens correlated SMB in the target pane", async () => {
    const toDiscoveredLocationItems = requiredFunction<(values: DiscoveredLocationCandidate[]) => unknown[]>(
      "toDiscoveredLocationItems",
    );
    const activateLocationItem = requiredFunction<(item: unknown, pane: "left" | "right") => Promise<unknown>>(
      "activateLocationItem",
    );
    if (!toDiscoveredLocationItems || !activateLocationItem) return;

    const smb = candidate({ kind: "smb", location_id: "network-share", port: 445 });
    const [item] = toDiscoveredLocationItems([smb]);

    await expect(activateLocationItem(item, "left")).resolves.toEqual({
      commandId: "locations.open",
      kind: "command",
    });
    expect(executeMock).toHaveBeenCalledWith("locations.open", {
      id: smb.location_id,
      pane: "left",
    });
  });

  it("hands an unmounted SMB draft to the unified dialog without running a command", async () => {
    const toDiscoveredLocationItems = requiredFunction<(values: DiscoveredLocationCandidate[]) => unknown[]>(
      "toDiscoveredLocationItems",
    );
    const activateLocationItem = requiredFunction<(item: unknown, pane: "left" | "right") => Promise<unknown>>(
      "activateLocationItem",
    );
    if (!toDiscoveredLocationItems || !activateLocationItem) return;

    const [item] = toDiscoveredLocationItems([
      candidate({ kind: "smb", location_id: null, port: 445 }),
    ]) as Array<{ action: string; actionCopy: string }>;
    expect(item).toBeDefined();
    if (!item) return;

    expect(item.action).toBe("smb-assist");
    expect(item.actionCopy).toBe("Mount with OS");
    await expect(activateLocationItem(item, "right")).resolves.toEqual({
      draft: {
        host: "build-box.local.",
        share: "",
        type: "smb",
      },
      kind: "network-location",
    });
    expect(executeMock).not.toHaveBeenCalled();
  });

  it("keeps OS-mount and external-client advisory kinds distinct and inert", async () => {
    const toDiscoveredLocationItems = requiredFunction<(values: DiscoveredLocationCandidate[]) => unknown[]>(
      "toDiscoveredLocationItems",
    );
    const filterLocationItems = requiredFunction<(values: unknown[], needle: string) => unknown[]>(
      "filterLocationItems",
    );
    const locationMenuItemAriaLabel = requiredFunction<(item: unknown) => string>(
      "locationMenuItemAriaLabel",
    );
    const activateLocationItem = requiredFunction<(item: unknown, pane: "left" | "right") => Promise<unknown>>(
      "activateLocationItem",
    );
    if (!toDiscoveredLocationItems || !filterLocationItems || !locationMenuItemAriaLabel || !activateLocationItem) {
      return;
    }

    const fixtures = [
      candidate({
        instance_name: "Archive exports",
        kind: "os_mount",
        location_id: "must-not-open",
        port: 2049,
        service_type: "_nfs._tcp.local.",
      }),
      candidate({
        instance_name: "Team documents",
        kind: "external",
        location_id: "must-not-open",
        port: 443,
        service_type: "_webdavs._tcp.local.",
      }),
    ];
    const items = toDiscoveredLocationItems(fixtures) as Array<{
      action: string;
      actionCopy: string;
    }>;

    expect(items.map((item) => [item.action, item.actionCopy])).toEqual([
      ["inert-os-mount", "Mount with OS"],
      ["inert-external", "Use external client"],
    ]);
    expect(filterLocationItems(items, "_NFS._TCP")).toEqual([items[0]]);
    expect(filterLocationItems(items, "webdavs")).toEqual([items[1]]);
    expect(locationMenuItemAriaLabel(items[0])).toContain("Mount with OS");
    expect(locationMenuItemAriaLabel(items[1])).toContain("Use external client");
    await expect(activateLocationItem(items[0], "left")).resolves.toBeNull();
    await expect(activateLocationItem(items[1], "right")).resolves.toBeNull();
    expect(executeMock).not.toHaveBeenCalled();
  });
});

describe("manual network-location activation", () => {
  it("routes an empty SFTP draft without any navigation, save, or discovery work", () => {
    const manualNetworkLocationActivation = requiredFunction<() => unknown>(
      "manualNetworkLocationActivation",
    );
    const routeLocationActivation = requiredFunction<(
      outcome: unknown,
      handlers: {
        onCancel: () => void;
        onCommand: (commandId: string) => void;
        onNetworkLocation: (draft: unknown) => void;
      },
    ) => void>("routeLocationActivation");
    if (!manualNetworkLocationActivation || !routeLocationActivation) return;

    const handlers = {
      onCancel: vi.fn(),
      onCommand: vi.fn(),
      onNetworkLocation: vi.fn(),
    };
    const outcome = manualNetworkLocationActivation();

    routeLocationActivation(outcome, handlers);

    expect(outcome).toEqual({
      draft: {
        auto_reconnect: false,
        host: "",
        nickname: "",
        port: 22,
        remote_root: "/",
        type: "sftp",
        username: "",
      },
      kind: "network-location",
    });
    expect(handlers.onNetworkLocation).toHaveBeenCalledOnce();
    expect(handlers.onNetworkLocation).toHaveBeenCalledWith(
      (outcome as { draft: unknown }).draft,
    );
    expect(handlers.onCommand).not.toHaveBeenCalled();
    expect(handlers.onCancel).not.toHaveBeenCalled();
    expect(executeMock).not.toHaveBeenCalled();
    expect(queryMock).not.toHaveBeenCalled();
  });

  it("uses Enter on the focused footer action without confirming a row", () => {
    const handleManualNetworkLocationKey = requiredFunction<(
      event: {
        key: string;
        preventDefault: () => void;
        stopPropagation: () => void;
      },
      activate: () => void,
    ) => void>("handleManualNetworkLocationKey");
    const handleLocationsOverlayKey = requiredFunction<(
      event: { key: string; preventDefault: () => void; stopPropagation: () => void },
      actions: Record<string, () => void>,
    ) => void>("handleLocationsOverlayKey");
    const manualNetworkLocationActivation = requiredFunction<() => unknown>(
      "manualNetworkLocationActivation",
    );
    const routeLocationActivation = requiredFunction<(
      outcome: unknown,
      handlers: {
        onCancel: () => void;
        onCommand: (commandId: string) => void;
        onNetworkLocation: (draft: unknown) => void;
      },
    ) => void>("routeLocationActivation");
    if (
      !handleManualNetworkLocationKey ||
      !handleLocationsOverlayKey ||
      !manualNetworkLocationActivation ||
      !routeLocationActivation
    ) return;

    let propagationStopped = false;
    const event = {
      key: "Enter",
      preventDefault: vi.fn(),
      stopPropagation: vi.fn(() => {
        propagationStopped = true;
      }),
    };
    const rowActions = {
      cancel: vi.fn(),
      confirm: vi.fn(),
      moveDown: vi.fn(),
      moveUp: vi.fn(),
    };
    const handlers = {
      onCancel: vi.fn(),
      onCommand: vi.fn(),
      onNetworkLocation: vi.fn(),
    };

    handleManualNetworkLocationKey(event, () => {
      routeLocationActivation(manualNetworkLocationActivation(), handlers);
    });
    if (!propagationStopped) handleLocationsOverlayKey(event, rowActions);

    expect(event.preventDefault).toHaveBeenCalledOnce();
    expect(event.stopPropagation).toHaveBeenCalledOnce();
    expect(handlers.onNetworkLocation).toHaveBeenCalledOnce();
    expect(handlers.onCommand).not.toHaveBeenCalled();
    expect(handlers.onCancel).not.toHaveBeenCalled();
    expect(rowActions.confirm).not.toHaveBeenCalled();
    expect(executeMock).not.toHaveBeenCalled();
    expect(queryMock).not.toHaveBeenCalled();
  });
});

describe("locations overlay keyboard boundary", () => {
  it("stops Escape and cancels without navigating", () => {
    const handleLocationsOverlayKey = requiredFunction<(
      event: { key: string; preventDefault: () => void; stopPropagation: () => void },
      actions: Record<string, () => void>,
    ) => void>("handleLocationsOverlayKey");
    if (!handleLocationsOverlayKey) return;
    const event = { key: "Escape", preventDefault: vi.fn(), stopPropagation: vi.fn() };
    const actions = { cancel: vi.fn(), confirm: vi.fn(), moveDown: vi.fn(), moveUp: vi.fn() };

    handleLocationsOverlayKey(event, actions);

    expect(event.stopPropagation).toHaveBeenCalledOnce();
    expect(event.preventDefault).toHaveBeenCalledOnce();
    expect(actions.cancel).toHaveBeenCalledOnce();
    expect(actions.confirm).not.toHaveBeenCalled();
    expect(actions.moveDown).not.toHaveBeenCalled();
    expect(actions.moveUp).not.toHaveBeenCalled();
  });

  it("stops an ordinary input key without preventing text entry", () => {
    const handleLocationsOverlayKey = requiredFunction<(
      event: { key: string; preventDefault: () => void; stopPropagation: () => void },
      actions: Record<string, () => void>,
    ) => void>("handleLocationsOverlayKey");
    if (!handleLocationsOverlayKey) return;
    const event = { key: "x", preventDefault: vi.fn(), stopPropagation: vi.fn() };
    const actions = { cancel: vi.fn(), confirm: vi.fn(), moveDown: vi.fn(), moveUp: vi.fn() };

    handleLocationsOverlayKey(event, actions);

    expect(event.stopPropagation).toHaveBeenCalledOnce();
    expect(event.preventDefault).not.toHaveBeenCalled();
    expect(Object.values(actions).every((action) => action.mock.calls.length === 0)).toBe(true);
  });
});

describe("discovered accessible copy", () => {
  it("names a row with its instance, endpoint, service, and honest action", () => {
    const toDiscoveredLocationItems = requiredFunction<(values: DiscoveredLocationCandidate[]) => unknown[]>(
      "toDiscoveredLocationItems",
    );
    const locationMenuItemAriaLabel = requiredFunction<(item: unknown) => string>(
      "locationMenuItemAriaLabel",
    );
    if (!toDiscoveredLocationItems || !locationMenuItemAriaLabel) return;
    const fixture = candidate({ kind: "smb", location_id: null, port: 445 });
    const [item] = toDiscoveredLocationItems([fixture]);

    const label = locationMenuItemAriaLabel(item);

    for (const text of [fixture.instance_name, fixture.host, fixture.service_type, String(fixture.port), "Mount with OS"]) {
      expect(label).toContain(text);
    }
  });
});
