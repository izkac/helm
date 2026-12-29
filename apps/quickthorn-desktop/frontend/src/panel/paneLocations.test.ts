import { describe, expect, it } from "vitest";
import type { ConnectionInfo, LocationInfo, ProviderKind } from "../generated/api";
import { composeLocationStrip, availabilityCopy, providerGlyph, providerPresentation } from "./paneLocations";

const location = (partial: Partial<LocationInfo> = {}): LocationInfo => ({ id: "loc:local:/", label: "Home", root: "/", kind: "Local", availability: "Available", ...partial });
const connection = (partial: Partial<ConnectionInfo> = {}): ConnectionInfo => ({ id: "c-fixture-box", nickname: "box", host: "box.test", port: 22, username: "me", remote_root: "/", auto_reconnect: false, kind: "sftp", credential_present: true, location_id: "loc:sftp:me@box.test:22/", connected: false, availability: "Unknown", ...partial });

describe("pane chrome presentations", () => {
  it("presents every ProviderKind with a stable icon and the core-owned label", () => {
    const kinds: ProviderKind[] = ["Unknown", "System", "Local", "Network", "Sftp", "Archive", "Virtual"];
    expect(kinds.map((kind) => providerPresentation(kind, `Core ${kind}`))).toEqual([
      { icon: "unknown", label: "Core Unknown" }, { icon: "system", label: "Core System" },
      { icon: "drive", label: "Core Local" }, { icon: "network", label: "Core Network" },
      { icon: "remote", label: "Core Sftp" }, { icon: "archive", label: "Core Archive" },
      { icon: "virtual", label: "Core Virtual" },
    ]);
  });
  it("provides seven unique nonempty visible SVG geometries", () => {
    const kinds: ProviderKind[] = ["Unknown", "System", "Local", "Network", "Sftp", "Archive", "Virtual"];
    const geometries = kinds.map((kind) => providerGlyph(kind).paths.join("|"));
    expect(geometries.every(Boolean)).toBe(true);
    expect(new Set(geometries).size).toBe(kinds.length);
  });
});

describe("location strip composer", () => {
  it("keeps the human Location label unchanged in the mounted row", () => {
    const humanLabel = "storage on atheneum.local";
    const items = composeLocationStrip([
      location({ id: "network-share", label: humanLabel, kind: "Network" }),
    ], []);

    expect(items).toHaveLength(1);
    expect(items[0]).toMatchObject({ label: humanLabel, action: "open" });
  });
  it("preserves Location order, appends saved-only connections, dedupes by shared identity, and prefers mounted", () => {
    const mounted = location({ id: "shared", label: "Mounted", kind: "Remote" });
    const local = location();
    const saved = connection({ location_id: "shared", connected: true, nickname: "duplicate" });
    const disconnected = connection({ location_id: "saved", nickname: "saved" });
    expect(composeLocationStrip([mounted, local], [disconnected, saved])).toEqual([
      { locationId: "shared", label: "duplicate", kind: "Remote", root: "/", totalBytes: null, availableBytes: null, capacityCopy: "Space unknown", usedRatio: null, availability: "Available", availabilityCopy: "Available", action: "open", actionCopy: "Open", locationIdForOpen: "shared" },
      { locationId: local.id, label: "Home", kind: "Local", root: "/", totalBytes: null, availableBytes: null, capacityCopy: "Space unknown", usedRatio: null, availability: "Available", availabilityCopy: "Available", action: "open", actionCopy: "Open", locationIdForOpen: local.id },
      { locationId: "saved", label: "saved", availability: "Unknown", availabilityCopy: "Availability unknown", action: "connect", actionCopy: "Disconnected — Connect", nickname: "saved" },
    ]);
  });
  it("carries typed kind and exact root only for mounted Location controls", () => {
    const local = location({ id: "local", kind: "Local", root: "/fixture-local" });
    const saved = connection({ location_id: "saved" });
    const items = composeLocationStrip([local], [saved]);
    expect(items[0]).toMatchObject({ locationId: "local", kind: "Local", root: "/fixture-local" });
    expect(items[1]).not.toHaveProperty("kind");
    expect(items[1]).not.toHaveProperty("root");
  });
  it("keeps availability separate from actions and never reconnects connected-without-mounted", () => {
    expect(availabilityCopy("Available")).toBe("Available");
    expect(availabilityCopy("Unavailable")).toBe("Unavailable");
    expect(availabilityCopy("Unknown")).toBe("Availability unknown");
    const network = location({ id: "net", kind: "Network", availability: "Unknown" });
    const inconsistent = connection({ location_id: "odd", connected: true, availability: "Available" });
    const items = composeLocationStrip([network], [inconsistent]);
    expect(items[0]).toMatchObject({ action: "open", availabilityCopy: "Availability unknown" });
    expect(items[1]).toEqual({ locationId: "odd", label: "box", availability: "Available", availabilityCopy: "Available", action: "none", actionCopy: "Connected" });
    expect(JSON.stringify(items)).not.toContain("offline");
  });
  it("renders every deduped location and saved-only connection without a silent cap", () => {
    const locations = Array.from({ length: 40 }, (_, i) => location({ id: `l${i}`, label: `L${i}` }));
    const connections = Array.from({ length: 40 }, (_, i) => connection({ location_id: i < 5 ? `l${i}` : `c${i}`, nickname: `C${i}` }));
    const items = composeLocationStrip(locations, connections);
    expect(items).toHaveLength(75);
    expect(items.map((item) => item.locationId)).toEqual([
      ...locations.map((item) => item.id), ...connections.slice(5).map((item) => item.location_id),
    ]);
    expect(items.at(-1)).toMatchObject({ locationId: "c39", action: "connect" });
  });
  it("uses a saved SMB nickname on the matching GVfs network Location so Open stays clickable", () => {
    const gvfs = location({
      id: "loc:/run/user/1000/gvfs/smb-share:server=atheneum.local.,share=storage",
      label: "smb-share:server=atheneum.local.,share=storage",
      kind: "Network",
      root: "/run/user/1000/gvfs/smb-share:server=atheneum.local.,share=storage",
    });
    const storage = connection({
      nickname: "Storage",
      kind: "smb",
      host: "atheneum.local.",
      share: "storage",
      connected: true,
      location_id: gvfs.id,
    });
    const items = composeLocationStrip([gvfs], [storage]);
    expect(items).toHaveLength(1);
    expect(items[0]).toMatchObject({
      label: "Storage",
      action: "open",
      locationIdForOpen: gvfs.id,
    });
  });
});
