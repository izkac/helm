import { beforeEach, describe, expect, it, vi } from "vitest";

import type {
  ConnectionInfo,
  DiscoveredLocationCandidate,
  LocationInfo,
} from "../generated/api";
import type { LocationStripItem } from "../panel/paneLocations";

const queryMock = vi.fn();
const executeMock = vi.fn();
vi.mock("../api", () => ({
  query: (...args: unknown[]) => queryMock(...args),
}));
vi.mock("../coreCommandGateway", () => ({
  execute: (...args: unknown[]) => executeMock(...args),
}));

const {
  clampLocationsIndex,
  confirmCommand,
  connectLocation,
  filterLocationItems,
  groupLocationItems,
  loadLocationMenu,
  loadLocations,
  openLocation,
  toDiscoveredLocationItems,
} = await import("./locations");

beforeEach(() => {
  queryMock.mockReset();
  executeMock.mockReset();
  executeMock.mockResolvedValue(undefined);
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((accept) => {
    resolve = accept;
  });
  return { promise, resolve };
}

describe("loadLocations", () => {
  it("returns entries from Query::Locations", async () => {
    const fixture: LocationInfo[] = [
      {
        id: "sys-home",
        label: "Home",
        kind: "System",
        root: "/home/user",
        availability: "Available",
      },
      {
        id: "local-data",
        label: "Data",
        kind: "Local",
        root: "/mnt/data",
        availability: "Available",
      },
    ];
    queryMock.mockResolvedValueOnce({ Locations: fixture });

    const loaded = await loadLocations();

    expect(queryMock).toHaveBeenCalledWith("Locations");
    expect(loaded).toEqual(fixture);
    // Discriminating: ids differ so a bug that duplicated the first entry
    // would fail the length/equality checks derived from the fixture.
    expect(loaded).toHaveLength(fixture.length);
    expect(loaded[0]!.id).not.toBe(loaded[1]!.id);
  });

  it("rejects when the bridge answers a different query", async () => {
    queryMock.mockResolvedValueOnce({ Hotlist: [] });

    await expect(loadLocations()).rejects.toThrow(/expected a Locations result/);
  });
});

describe("openLocation", () => {
  it("executes locations.open with id and target pane", async () => {
    await openLocation("sys-home", "right");

    expect(executeMock).toHaveBeenCalledWith("locations.open", {
      id: "sys-home",
      pane: "right",
    });
  });

  it("passes left pane distinctly from right", async () => {
    await openLocation("local-data", "left");

    expect(executeMock).toHaveBeenCalledWith("locations.open", {
      id: "local-data",
      pane: "left",
    });
    expect(executeMock).not.toHaveBeenCalledWith("locations.open", {
      id: "local-data",
      pane: "right",
    });
  });
});

describe("clampLocationsIndex", () => {
  it("clamps against the fixture length", () => {
    const count = [
      { id: "a", label: "A", kind: "Local" as const, root: "/a" },
      { id: "b", label: "B", kind: "Local" as const, root: "/b" },
    ].length;
    expect(clampLocationsIndex(99, count)).toBe(count - 1);
    expect(clampLocationsIndex(-1, count)).toBe(0);
    expect(clampLocationsIndex(0, 0)).toBe(0);
  });
});

const location = (overrides: Partial<LocationInfo>): LocationInfo => ({
  availability: "Available",
  id: "local-root",
  kind: "Local",
  label: "Disk",
  root: "/",
  ...overrides,
});

const connection = (overrides: Partial<ConnectionInfo>): ConnectionInfo => ({
  auto_reconnect: false,
  availability: "Unknown",
  connected: false,
  credential_present: true,
  host: "box.test",
  id: "c-fixture-conn-box",
  kind: "sftp",
  location_id: "conn-box",
  nickname: "Box",
  port: 22,
  remote_root: null,
  username: "me",
  ...overrides,
});

describe("loadLocationMenu", () => {
  it("hydrates the drive cache before publishing mounted and saved rows", async () => {
    const hydration = deferred<void>();
    executeMock.mockReturnValueOnce(hydration.promise);
    queryMock.mockResolvedValueOnce({ Locations: [location({})] });
    queryMock.mockResolvedValueOnce({
      Connections: [connection({}), connection({ location_id: "conn-nas", nickname: "NAS", connected: true, availability: "Available" })],
    });

    const loading = loadLocationMenu();
    await vi.waitFor(() => {
      expect(executeMock).toHaveBeenCalledWith("locations.list", { refresh: true });
    });
    expect(queryMock).not.toHaveBeenCalled();

    hydration.resolve();
    const menu = await loading;

    expect(queryMock).toHaveBeenNthCalledWith(1, "Locations");
    expect(queryMock).toHaveBeenNthCalledWith(2, "Connections");
    expect(menu.map((item) => [item.label, item.action])).toEqual([
      ["Disk", "open"],
      ["Box", "connect"],
      ["NAS", "none"],
    ]);
  });

  it("rejects when either bridge answer mismatches its query", async () => {
    queryMock.mockResolvedValueOnce({ Hotlist: [] });
    queryMock.mockResolvedValueOnce({ Connections: [] });
    await expect(loadLocationMenu()).rejects.toThrow(/expected a Locations result/);

    queryMock.mockResolvedValueOnce({ Locations: [] });
    queryMock.mockResolvedValueOnce({ Hotlist: [] });
    await expect(loadLocationMenu()).rejects.toThrow(/expected a Connections result/);
  });
});

describe("connectLocation", () => {
  it("executes connections.connect with nickname and target pane", async () => {
    await connectLocation("Box", "right");

    expect(executeMock).toHaveBeenCalledWith("connections.connect", {
      nickname: "Box",
      pane: "right",
    });
    expect(executeMock).not.toHaveBeenCalledWith("locations.open", expect.anything());
  });
});

const openItem: LocationStripItem = {
  locationId: "local-root", label: "Disk", kind: "Local", root: "/",
  totalBytes: null, availableBytes: null, capacityCopy: "Space unknown", usedRatio: null,
  availability: "Available", availabilityCopy: "Available",
  action: "open", actionCopy: "Open", locationIdForOpen: "local-root",
};
const systemItem: LocationStripItem = {
  locationId: "sys-home", label: "Home", kind: "System", root: "/home/user",
  totalBytes: null, availableBytes: null, capacityCopy: "Space unknown", usedRatio: null,
  availability: "Available", availabilityCopy: "Available",
  action: "open", actionCopy: "Open", locationIdForOpen: "sys-home",
};
const connectItem: LocationStripItem = {
  locationId: "conn-box", label: "Box",
  availability: "Unknown", availabilityCopy: "Availability unknown",
  action: "connect", actionCopy: "Disconnected — Connect", nickname: "Box",
};
const connectedItem: LocationStripItem = {
  locationId: "conn-nas", label: "NAS",
  availability: "Available", availabilityCopy: "Available",
  action: "none", actionCopy: "Connected",
};

describe("filterLocationItems", () => {
  const items = [openItem, systemItem, connectItem];

  it("matches labels case-insensitively and returns a copy for a blank needle", () => {
    expect(filterLocationItems(items, "disk")).toEqual([openItem]);
    const all = filterLocationItems(items, "  ");
    expect(all).toEqual(items);
    expect(all).not.toBe(items);
  });

  it("matches the root only for open items", () => {
    expect(filterLocationItems(items, "/HOME")).toEqual([systemItem]);
    expect(filterLocationItems(items, "box")).toEqual([connectItem]);
    expect(filterLocationItems(items, "no-such-needle")).toEqual([]);
  });
});

describe("groupLocationItems", () => {
  it("orders sections System, Local, Network, Remote, Connections and omits empties", () => {
    const remoteItem: LocationStripItem = {
      locationId: "remote-id", label: "Mounted", kind: "Remote", root: "/mnt/box",
      totalBytes: null, availableBytes: null, capacityCopy: "Space unknown", usedRatio: null,
      availability: "Available", availabilityCopy: "Available",
      action: "open", actionCopy: "Open", locationIdForOpen: "remote-id",
    };
    const sections = groupLocationItems([connectItem, openItem, connectedItem, systemItem, remoteItem]);

    expect(sections.map((section) => section.title)).toEqual(["System", "Local", "Remote", "Connections"]);
    expect(sections.find((section) => section.title === "System")?.items).toEqual([systemItem]);
    expect(sections.find((section) => section.title === "Connections")?.items).toEqual([connectItem, connectedItem]);
    expect(groupLocationItems([])).toEqual([]);
  });
});

describe("toDiscoveredLocationItems", () => {
  it("retains a server candidate even when one share is mounted", () => {
    const mountedNetworkItem: LocationStripItem = {
      ...openItem,
      kind: "Network",
      label: "Mounted NAS",
      locationId: "network-nas",
      locationIdForOpen: "network-nas",
      root: "/run/user/1000/gvfs/nas",
    };
    const candidates: DiscoveredLocationCandidate[] = [
      {
        hint: "Already mounted",
        host: "nas.local.",
        instance_name: "Mounted NAS discovery",
        kind: "smb",
        location_id: mountedNetworkItem.locationId,
        port: 445,
        service_type: "_smb._tcp.local.",
      },
      {
        hint: "Connection id is not a mounted Location id",
        host: "saved.local.",
        instance_name: "Saved connection discovery",
        kind: "smb",
        location_id: connectedItem.locationId,
        port: 445,
        service_type: "_smb._tcp.local.",
      },
      {
        hint: "Not correlated",
        host: "new.local.",
        instance_name: "New NAS",
        kind: "smb",
        location_id: null,
        port: 445,
        service_type: "_smb._tcp.local.",
      },
    ];
    const snapshotBefore = structuredClone(candidates);

    const items = toDiscoveredLocationItems(candidates);

    expect(items.map((item) => item.label)).toEqual([
      "Mounted NAS discovery",
      "Saved connection discovery",
      "New NAS",
    ]);
    expect(candidates).toEqual(snapshotBefore);
  });
});

describe("confirmCommand", () => {
  it("maps row actions to command ids and null for connected rows", () => {
    expect(confirmCommand(openItem)).toBe("locations.open");
    expect(confirmCommand(connectItem)).toBe("connections.connect");
    expect(confirmCommand(connectedItem)).toBeNull();
  });
});
