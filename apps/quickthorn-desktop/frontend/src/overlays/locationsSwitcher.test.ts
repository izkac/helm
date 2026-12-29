/**
 * The compact known-place switcher (workspace-network-browser task 5.1, N01).
 *
 * Locations stopped being a second network browser: it is This device / Saved /
 * Other connected, deduplicated by endpoint, with one short state per row and
 * a pinned Browse network / Connect to server / Manage saved footer. Server
 * browsing lives on the pane's Network route now.
 */
import { describe, expect, it } from "vitest";

import { CoreCommandGateway } from "../coreCommandGateway";
import type {
  CatalogueMount,
  CatalogueRow,
  Command,
  ConnectionInfo,
  LocationInfo,
  Query,
  QueryResult,
} from "../generated/api";
import { composeLocationStrip } from "../panel/paneLocations";
import {
  browseNetworkInPane,
  composeSwitcherGroups,
  loadSwitcherSnapshot,
  openSwitcherRow,
  switcherBoundsCopy,
  switcherRowAriaLabel,
  type SwitcherRow,
} from "./locationsSwitcher";

function mount(overrides: Partial<CatalogueMount> = {}): CatalogueMount {
  return {
    label: "Multimedia · Desktop session",
    location_id: "loc:smb:multimedia",
    root: "/run/user/1000/gvfs/smb-share:server=atheneum.local,share=multimedia",
    disconnect_supported: true,
    disconnect_reason: null,
    ...overrides,
  };
}

function catalogueRow(overrides: Partial<CatalogueRow> = {}): CatalogueRow {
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

function location(overrides: Partial<LocationInfo> = {}): LocationInfo {
  return {
    id: "loc:local:/",
    label: "Home",
    root: "/home/irena",
    kind: "Local",
    availability: "Available",
    total_bytes: 512 * 1024 ** 3,
    available_bytes: 128 * 1024 ** 3,
    ...overrides,
  };
}

function connection(overrides: Partial<ConnectionInfo> = {}): ConnectionInfo {
  return {
    nickname: "Work server",
    host: "devbox.local",
    id: "c-fixture-work-server",
    port: 22,
    username: "irena",
    remote_root: "/",
    auto_reconnect: false,
    kind: "sftp",
    credential_present: true,
    location_id: "loc:sftp:irena@devbox.local:22/",
    connected: false,
    availability: "Unknown",
    ...overrides,
  };
}

const noFilter = { filter: "" };

function groups(input: Parameters<typeof composeSwitcherGroups>[0]) {
  return composeSwitcherGroups(input);
}

describe("switcher groups", () => {
  it("classifies This device by the platform's own drive kinds, never by path shape", () => {
    const strip = composeLocationStrip(
      [
        location(),
        location({ id: "loc:system:/", label: "System", root: "/", kind: "System" }),
        // A technical-looking root is still a real local drive.
        location({ id: "loc:local:/mnt/archive", label: "Archive SSD", root: "/mnt/archive" }),
        location({ id: "loc:net:media", label: "media", root: "/mnt/media", kind: "Network" }),
      ],
      [],
    );

    const device = groups({ locations: strip, catalogue: [], ...noFilter })
      .find((group) => group.title === "This device");

    // Core's registry order is kept; only the classification is decided here.
    expect(device?.rows.map((row) => row.label)).toEqual(["Home", "System", "Archive SSD"]);
    expect(device?.rows.map((row) => row.label)).not.toContain("media");
    expect(device?.rows.every((row) => row.action.kind === "open")).toBe(true);
  });

  it("groups GitWorktree locations and makes missing worktrees non-openable", () => {
    const strip = composeLocationStrip(
      [
        location({
          id: "git-worktree:/repos/app",
          label: "app (main)",
          root: "/repos/app",
          kind: "GitWorktree",
          availability: "Available",
          total_bytes: null,
          available_bytes: null,
        }),
        location({
          id: "git-worktree:/repos/app-gone",
          label: "app-gone (old) · missing",
          root: "/repos/app-gone",
          kind: "GitWorktree",
          availability: "Unavailable",
          total_bytes: null,
          available_bytes: null,
        }),
      ],
      [],
    );
    const wtGroup = groups({ locations: strip, catalogue: [], ...noFilter })
      .find((group) => group.title === "Git worktrees");
    expect(wtGroup?.rows).toHaveLength(2);
    expect(wtGroup?.rows[0]?.action).toEqual({ kind: "open", locationId: "git-worktree:/repos/app" });
    expect(wtGroup?.rows[1]?.action).toEqual({ kind: "none" });
    expect(wtGroup?.rows[1]?.state).toBe("Missing");
  });

  it("UX-17 (NW15): a drive row names itself once and carries no Open label", () => {
    const strip = composeLocationStrip(
      [
        location({ id: "loc:local:/C", label: "C:", root: "/C" }),
        location({ id: "loc:local:/home", label: "Home", root: "/home/irena" }),
      ],
      [],
    );
    const rows = groups({ locations: strip, catalogue: [], ...noFilter })[0]!.rows;

    expect(rows[0]?.detail).toBe("");
    expect(rows[1]?.detail).toBe("/home/irena");
    expect(rows.map((row) => row.actionCopy)).toEqual(["", ""]);
    expect(switcherRowAriaLabel(rows[0]!)).not.toContain("/C");
  });

  it("never shows an invented zero capacity for a drive the platform could not measure", () => {
    const strip = composeLocationStrip(
      [location({ id: "loc:local:/unknown", label: "Unmeasured", total_bytes: null, available_bytes: null })],
      [],
    );
    const [row] = groups({ locations: strip, catalogue: [], ...noFilter })[0]!.rows;

    expect(row?.capacityCopy).toBeNull();
    expect(row?.usedRatio).toBeNull();
    expect(switcherRowAriaLabel(row!)).not.toContain("0 B");
  });

  it("lists a saved endpoint once even when it is also mounted", () => {
    const saved = catalogueRow({ saved_nicknames: ["Multimedia"], mounts: [mount()] });
    const strip = composeLocationStrip(
      [location({ id: "loc:smb:multimedia", label: "multimedia", root: "/run/user/1000/gvfs", kind: "Network" })],
      [],
    );

    const result = groups({ locations: strip, catalogue: [saved], ...noFilter });
    const savedGroup = result.find((group) => group.title === "Saved");
    const other = result.find((group) => group.title === "Other connected");

    expect(savedGroup?.rows.map((row) => row.key)).toEqual(["ep:smb:atheneum.local/multimedia"]);
    // The mount's own Location row is the same endpoint — not a second entry.
    expect(other).toBeUndefined();
    expect(result.flatMap((group) => group.rows).filter((row) => row.label === "multimedia")).toHaveLength(0);
  });

  it("puts an unsaved active mount in Other connected, and only when there is one", () => {
    const withoutMounts = groups({ locations: [], catalogue: [catalogueRow({ saved_nicknames: ["Multimedia"] })], ...noFilter });
    expect(withoutMounts.map((group) => group.title)).not.toContain("Other connected");

    const withMount = groups({ locations: [], catalogue: [catalogueRow({ mounts: [mount()] })], ...noFilter });
    expect(withMount.find((group) => group.title === "Other connected")?.rows.map((row) => row.label))
      .toEqual(["Multimedia"]);
  });

  it("gives each row one short state and shows the exact share address", () => {
    const result = groups({
      locations: composeLocationStrip([], [connection()]),
      catalogue: [
        catalogueRow({ saved_nicknames: ["Multimedia"], mounts: [mount()] }),
        catalogueRow({ id: "ep:smb:atheneum.local/storage", label: "Storage", share: "storage", saved_nicknames: ["Storage"] }),
      ],
      ...noFilter,
    });
    const saved = result.find((group) => group.title === "Saved")!.rows;

    expect(saved.map((row) => row.state)).toEqual(["Connected", "Not connected", "Not connected"]);
    expect(saved[0]?.detail).toBe("smb://atheneum.local/multimedia");
    expect(saved.map((row) => row.state).every((state) => state !== "Online")).toBe(true);
  });

  it("keeps the full name in the accessible label even when the row truncates", () => {
    const long = catalogueRow({ label: "Multimedia archive on the studio network", saved_nicknames: ["Multimedia archive on the studio network"] });
    const [row] = groups({ locations: [], catalogue: [long], ...noFilter })[0]!.rows;

    expect(switcherRowAriaLabel(row!)).toBe(
      "Multimedia archive on the studio network: smb://atheneum.local/multimedia; Not connected",
    );
  });

  it("filters names and canonical addresses without dropping a whole group silently", () => {
    const result = groups({
      locations: composeLocationStrip([location()], []),
      catalogue: [catalogueRow({ saved_nicknames: ["Multimedia"] })],
      filter: "atheneum",
    });

    expect(result.map((group) => group.title)).toEqual(["Saved"]);
    expect(result[0]!.rows.map((row) => row.label)).toEqual(["Multimedia"]);
  });
});

describe("retained search bounds", () => {
  it("says so when matches may exist outside retained data", () => {
    expect(switcherBoundsCopy({ truncated: true, retainedTotal: 64, matchedTotal: 3 }, "atl"))
      .toBe("Showing 3 of 64 retained locations. Browse network to search beyond them.");
  });

  it("stays quiet when the retained set is complete", () => {
    expect(switcherBoundsCopy({ truncated: false, retainedTotal: 5, matchedTotal: 5 }, "")).toBeNull();
  });
});

describe("opening the switcher", () => {
  it("reads cached facts only — no discover, no refresh, no capacity probe", async () => {
    const commands: Command[] = [];
    const queries: Query[] = [];
    const gateway = new CoreCommandGateway(async (command) => {
      commands.push(command);
      return null;
    });
    const queryCore = async (value: Query): Promise<QueryResult> => {
      queries.push(value);
      if (value === "Locations") return { Locations: [location()] };
      if (value === "Connections") return { Connections: [connection()] };
      if (typeof value !== "string" && "NetworkCatalogue" in value) {
        return {
          NetworkCatalogue: {
            status: "window", view: "saved_connected", rows: [catalogueRow({ saved_nicknames: ["Multimedia"] })],
            offset: 0, generation: 3, retained_total: 1, matched_total: 1, truncated: false,
          },
        };
      }
      throw new Error(`unexpected query ${JSON.stringify(value)}`);
    };

    const snapshot = await loadSwitcherSnapshot({ queryCore, commandGateway: gateway });

    expect(commands).toEqual([]);
    expect(queries).toEqual([
      "Locations",
      "Connections",
      { NetworkCatalogue: { view: "saved_connected", query: { filter: "", offset: 0 } } },
    ]);
    expect(snapshot.catalogue.map((row) => row.id)).toEqual(["ep:smb:atheneum.local/multimedia"]);
    expect(snapshot.bounds).toEqual({ truncated: false, retainedTotal: 1, matchedTotal: 1 });
  });
});

describe("row and footer actions target the invoking pane", () => {
  function harness() {
    const commands: Command[] = [];
    const gateway = new CoreCommandGateway(async (command) => {
      commands.push(command);
      return null;
    });
    return { commands, gateway };
  }

  const mountedRow = (): SwitcherRow => groups({
    locations: [],
    catalogue: [catalogueRow({ saved_nicknames: ["Multimedia"], mounts: [mount({ location_id: "loc:smb:exact" })] })],
    ...noFilter,
  })[0]!.rows[0]!;

  it.each(["left", "right"] as const)("opens exactly that location in the %s pane", async (pane) => {
    const seen = harness();
    await expect(openSwitcherRow(mountedRow(), pane, seen.gateway)).resolves.toEqual({ kind: "opened" });

    expect(seen.commands).toEqual([
      { Execute: { id: "locations.open", args: { id: "loc:smb:exact", pane } } },
    ]);
  });

  it("asks which mount instead of guessing when the endpoint is mounted twice", async () => {
    const seen = harness();
    const candidates = [mount({ location_id: "loc:a" }), mount({ location_id: "loc:b", label: "Multimedia · System mount" })];
    const row = groups({
      locations: [],
      catalogue: [catalogueRow({ saved_nicknames: ["Multimedia"], mounts: candidates })],
      ...noFilter,
    })[0]!.rows[0]!;

    await expect(openSwitcherRow(row, "left", seen.gateway)).resolves.toEqual({ kind: "choose-mount", candidates });
    expect(seen.commands).toEqual([]);
  });

  it.each(["left", "right"] as const)("runs Browse network for the %s pane", async (pane) => {
    const seen = harness();
    await browseNetworkInPane(pane, seen.gateway);

    expect(seen.commands).toEqual([
      { Execute: { id: "locations.browse_network", args: { pane } } },
    ]);
  });

  it("signs in a saved-but-disconnected endpoint, the shape core actually emits", async () => {
    const seen = harness();
    // Core emits every saved record as a catalogue row (workspace/catalogue.rs
    // `for saved in self.list_saved_connections()`), so the strip's own
    // connection row is deduplicated away. The endpoint row is the one the
    // user sees — and it must still be able to connect.
    const savedSftp = catalogueRow({
      id: "ep:sftp:irena@devbox.local:22",
      label: "devbox.local",
      host: "devbox.local",
      share: null,
      address: "sftp://devbox.local:22",
      protocol: "sftp",
      saved_nicknames: ["Work server"],
      capabilities: { browsable_server: false, connect_supported: true, disconnect_supported: false, reason: null },
    });
    const row = groups({
      locations: composeLocationStrip([], [connection()]),
      catalogue: [savedSftp],
      ...noFilter,
    }).find((group) => group.title === "Saved")!.rows[0]!;

    expect(row.label).toBe("Work server");
    expect(row.state).toBe("Not connected");
    expect(row.action).toEqual({ kind: "connect", nickname: "Work server" });
    expect(row.actionCopy).toBe("Sign in");

    await expect(openSwitcherRow(row, "right", seen.gateway)).resolves.toEqual({ kind: "connected" });
    expect(seen.commands).toEqual([
      { Execute: { id: "connections.connect", args: { nickname: "Work server", pane: "right" } } },
    ]);
  });

  it("offers Connect for a saved SMB share core has not mounted, by its saved nickname", async () => {
    const seen = harness();
    const row = groups({
      locations: [],
      catalogue: [catalogueRow({ saved_nicknames: ["Storage"] })],
      ...noFilter,
    })[0]!.rows[0]!;

    expect(row.action).toEqual({ kind: "connect", nickname: "Storage" });
    expect(row.actionCopy).toBe("Connect");
    await expect(openSwitcherRow(row, "left", seen.gateway)).resolves.toEqual({ kind: "connected" });
    expect(seen.commands).toEqual([
      { Execute: { id: "connections.connect", args: { nickname: "Storage", pane: "left" } } },
    ]);
  });

  it("keeps an unsaved, unmounted endpoint out of the switcher entirely", () => {
    // Nothing to connect by name and nothing mounted: it is a thing to
    // explore on the Nearby view, not a known place to switch to.
    expect(groups({
      locations: [],
      catalogue: [catalogueRow({ observation: "found_nearby" })],
      ...noFilter,
    })).toEqual([]);
  });
});
