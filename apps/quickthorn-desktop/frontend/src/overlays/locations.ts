/**
 * Pure helpers for the locations / drive-menu dropdown.
 */
import { query } from "../api";
import { execute } from "../coreCommandGateway";
import type {
  DiscoveredLocationCandidate,
  DiscoveredLocations,
  LocationInfo,
  NetworkShares,
  QueryResult,
} from "../generated/api";
import type { ExecutedPane } from "../keys/resolver";
import {
  composeLocationStrip,
  locationRowAriaLabel,
  type LocationStripItem,
} from "../panel/paneLocations";
import {
  defaultSftpNetworkLocationDraft,
  type NetworkLocationDraft,
} from "./addNetworkLocation";

export interface DiscoveredLocationMenuItem {
  source: "discovered";
  locationId: string;
  label: string;
  host: string;
  port: number;
  serviceType: string;
  candidate: DiscoveredLocationCandidate;
  action: "sftp-prefill" | "open-smb" | "smb-assist" | "inert-os-mount" | "inert-external";
  actionCopy: "Set up SFTP" | "Open mounted share" | "Mount with OS" | "Use external client";
}

export type LocationMenuItem = LocationStripItem | DiscoveredLocationMenuItem;

export function isDiscoveredLocationItem(
  item: LocationMenuItem,
): item is DiscoveredLocationMenuItem {
  return "source" in item && item.source === "discovered";
}

export function isInertDiscoveredLocationItem(item: DiscoveredLocationMenuItem): boolean {
  return item.action === "inert-os-mount" || item.action === "inert-external";
}

export type LocationActivation =
  | {
      kind: "command";
      commandId:
        | "locations.open"
        | "connections.connect"
        | "locations.open_smb_assist"
        | "locations.browse_network"
        | "trash.open";
    }
  | {
      kind: "network-location";
      draft: NetworkLocationDraft;
    }
  | null;

export interface LocationActivationHandlers {
  onCancel: () => void;
  onCommand: (
    commandId:
      | "locations.open"
      | "connections.connect"
      | "locations.open_smb_assist"
      | "locations.browse_network"
      | "trash.open",
  ) => void;
  onNetworkLocation: (draft: NetworkLocationDraft) => void;
}

/** Send every close outcome through one explicit parent callback. */
export function routeLocationActivation(
  outcome: LocationActivation,
  handlers: LocationActivationHandlers,
): void {
  if (outcome?.kind === "command") handlers.onCommand(outcome.commandId);
  else if (outcome?.kind === "network-location") {
    handlers.onNetworkLocation(outcome.draft);
  } else handlers.onCancel();
}

/** Manual setup starts with a secret-free, empty SFTP draft. */
export function manualNetworkLocationActivation(): LocationActivation {
  return {
    draft: defaultSftpNetworkLocationDraft(),
    kind: "network-location",
  };
}

export interface LocationMenuFlowSink {
  onBase: (items: LocationStripItem[]) => void;
}

/** Load the workspace Locations registry merged with saved connections. */
export async function loadLocationMenu(): Promise<LocationStripItem[]> {
  await execute("locations.list", { refresh: true });
  return loadCachedLocationMenu();
}

/** Re-read registry and saved records without starting a refresh command/event loop. */
export async function loadCachedLocationMenu(): Promise<LocationStripItem[]> {
  const locationsResult: QueryResult = await query("Locations");
  const connectionsResult: QueryResult = await query("Connections");
  if (!("Locations" in locationsResult)) {
    throw new Error(`expected a Locations result, got ${Object.keys(locationsResult)[0]}`);
  }
  if (!("Connections" in connectionsResult)) {
    throw new Error(`expected a Connections result, got ${Object.keys(connectionsResult)[0]}`);
  }
  return composeLocationStrip(locationsResult.Locations, connectionsResult.Connections);
}

/** Read the worker-owned bounded discovery cache without starting a browse. */
export async function loadDiscoveredLocations(): Promise<DiscoveredLocations> {
  const result: QueryResult = await query("DiscoveredLocations");
  if (!("DiscoveredLocations" in result)) {
    throw new Error(`expected a DiscoveredLocations result, got ${Object.keys(result)[0]}`);
  }
  return result.DiscoveredLocations;
}

/** Publish base rows first, then read the current bounded discovery cache. */
export async function loadLocationMenuFlow(
  sink: LocationMenuFlowSink,
  discovery: DiscoverySnapshotRefresh,
  loadBase: () => Promise<LocationStripItem[]> = loadLocationMenu,
): Promise<void> {
  const base = await loadBase();
  sink.onBase(base);
  await discovery.refresh();
}

export interface DiscoverySnapshotRefresh {
  refresh: () => Promise<void>;
  dispose: () => void;
}

/**
 * Sequence cached discovery reads so only the newest mounted request can
 * replace the menu snapshot.
 */
export function createDiscoverySnapshotRefresh(
  publish: (snapshot: DiscoveredLocations) => void,
  reject: (error: unknown) => void,
  load: () => Promise<DiscoveredLocations> = loadDiscoveredLocations,
): DiscoverySnapshotRefresh {
  let alive = true;
  let newestRequest = 0;
  return {
    refresh: async () => {
      const request = ++newestRequest;
      try {
        const snapshot = await load();
        if (alive && request === newestRequest) publish(snapshot);
      } catch (error) {
        if (alive && request === newestRequest) reject(error);
      }
    },
    dispose: () => {
      alive = false;
      newestRequest += 1;
    },
  };
}

/** Raw Locations query — the locations-menu autorun picks from uncomposed info. */
export async function loadLocations(): Promise<LocationInfo[]> {
  const result: QueryResult = await query("Locations");
  if (!("Locations" in result)) {
    throw new Error(`expected a Locations result, got ${Object.keys(result)[0]}`);
  }
  return result.Locations;
}

/** Open a location into the target pane via `locations.open`. */
export async function openLocation(id: string, pane: ExecutedPane): Promise<void> {
  await execute("locations.open", { id, pane });
}

/** Connect a saved connection into the target pane via `connections.connect`. */
export async function connectLocation(nickname: string, pane: ExecutedPane): Promise<void> {
  await execute("connections.connect", { nickname, pane });
}

/** Keep the highlight index inside `[0, count)` (or `0` when empty). */
export function clampLocationsIndex(index: number, count: number): number {
  if (count <= 0) return 0;
  if (index < 0) return 0;
  if (index >= count) return count - 1;
  return index;
}

/** Case-insensitive type-ahead over label (and root for mounted locations). */
export function filterLocationItems(items: readonly LocationMenuItem[], needle: string): LocationMenuItem[] {
  const query_ = needle.trim().toLowerCase();
  if (query_ === "") return [...items];
  return items.filter((item) => {
    if (isDiscoveredLocationItem(item)) {
      return [
        item.label,
        item.candidate.instance_name,
        item.host,
        item.serviceType,
        String(item.port),
      ].some((value) => value.toLowerCase().includes(query_));
    }
    return item.label.toLowerCase().includes(query_)
      || (item.action === "open" && item.root.toLowerCase().includes(query_));
  });
}

export interface LocationMenuSection {
  title: string;
  items: LocationMenuItem[];
}

const SECTION_ORDER = ["System", "Local", "Network", "Remote", "Connections", "Discovered"] as const;

/** Group menu items into stable, non-empty sections. */
export function groupLocationItems(items: readonly LocationMenuItem[]): LocationMenuSection[] {
  const sections: LocationMenuSection[] = [];
  for (const title of SECTION_ORDER) {
    const sectionItems = items.filter((item) => {
      if (isDiscoveredLocationItem(item)) return title === "Discovered";
      if (title === "Discovered") return false;
      return item.action === "open" ? item.kind === title : title === "Connections";
    });
    if (sectionItems.length > 0) sections.push({ title, items: sectionItems });
  }
  return sections;
}

/** Convert service candidates without conflating a server with its mounted shares. */
export function toDiscoveredLocationItems(
  candidates: readonly DiscoveredLocationCandidate[],
): DiscoveredLocationMenuItem[] {
  return candidates
    .map((candidate) => {
      const action = candidate.kind === "sftp"
        ? "sftp-prefill" as const
        : candidate.kind === "smb" && candidate.location_id != null
          ? "open-smb" as const
          : candidate.kind === "smb"
            ? "smb-assist" as const
          : candidate.kind === "external"
            ? "inert-external" as const
            : "inert-os-mount" as const;
      const actionCopy = action === "sftp-prefill"
        ? "Set up SFTP" as const
        : action === "open-smb"
          ? "Open mounted share" as const
          : action === "inert-external"
            ? "Use external client" as const
            : "Mount with OS" as const;
      return {
        source: "discovered",
        locationId: candidate.location_id
          ?? `discovered:${candidate.kind}:${candidate.host}:${candidate.port}:${candidate.instance_name}`,
        label: candidate.instance_name,
        host: candidate.host,
        port: candidate.port,
        serviceType: candidate.service_type,
        candidate,
        action,
        actionCopy,
      };
    });
}

/** Accessible copy includes the endpoint facts that filtering exposes. */
export function locationMenuItemAriaLabel(item: LocationMenuItem): string {
  if (!isDiscoveredLocationItem(item)) return locationRowAriaLabel(item);
  return `${item.label}: ${item.host}:${item.port}; ${item.serviceType}; ${item.actionCopy}`;
}

/** Execute a real row action, return a typed form handoff, or keep an inert row inert. */
export async function activateLocationItem(
  item: LocationMenuItem,
  pane: ExecutedPane,
): Promise<LocationActivation> {
  if (isDiscoveredLocationItem(item)) {
    if (item.action === "sftp-prefill") {
      return {
        kind: "network-location",
        draft: {
          type: "sftp",
          nickname: item.candidate.instance_name,
          host: item.candidate.host,
          port: item.candidate.port,
          username: "",
          remote_root: "/",
          auto_reconnect: false,
        },
      };
    }
    if (item.action === "smb-assist") {
      return {
        kind: "network-location",
        draft: { type: "smb", host: item.host, share: "" },
      };
    }
    if (isInertDiscoveredLocationItem(item)) return null;
    const locationId = item.candidate.location_id;
    if (locationId == null) return null;
    await openLocation(locationId, pane);
    return { kind: "command", commandId: "locations.open" };
  }
  if (item.action === "none") return null;
  if (item.action === "open") {
    await openLocation(item.locationIdForOpen, pane);
    return { kind: "command", commandId: "locations.open" };
  }
  await connectLocation(item.nickname, pane);
  return { kind: "command", commandId: "connections.connect" };
}

export interface LocationsOverlayKeyEvent {
  key: string;
  preventDefault: () => void;
  stopPropagation: () => void;
}

export interface LocationsOverlayKeyActions {
  cancel: () => void;
  confirm: () => void;
  moveDown: () => void;
  moveUp: () => void;
}

/** Keep footer Enter from becoming a row confirmation in the dialog handler. */
export function handleManualNetworkLocationKey(
  event: LocationsOverlayKeyEvent,
  activate: () => void,
): void {
  if (event.key !== "Enter") return;
  event.preventDefault();
  event.stopPropagation();
  activate();
}

/** Keep all owned key events away from workspace chords without blocking typing. */
export function handleLocationsOverlayKey(
  event: LocationsOverlayKeyEvent,
  actions: LocationsOverlayKeyActions,
): void {
  event.stopPropagation();
  if (event.key === "Escape") {
    event.preventDefault();
    actions.cancel();
  } else if (event.key === "ArrowDown") {
    event.preventDefault();
    actions.moveDown();
  } else if (event.key === "ArrowUp") {
    event.preventDefault();
    actions.moveUp();
  } else if (event.key === "Enter") {
    event.preventDefault();
    actions.confirm();
  }
}

/** The command a row confirm dispatches, or null for a connected no-op row. */
export function confirmCommand(item: LocationStripItem): "locations.open" | "connections.connect" | null {
  if (item.action === "open") return "locations.open";
  if (item.action === "connect") return "connections.connect";
  return null;
}


export function unprojectedLocationItems(entries: readonly LocationStripItem[], network: NetworkShares | null): LocationStripItem[] {
  const shares = network?.servers.flatMap((server) => server.shares) ?? [];
  return entries.filter((item) => item.action === "open"
    ? !shares.some((share) => share.mounts.some((mount) => mount.location_id === item.locationIdForOpen))
    : !("nickname" in item && shares.some((share) => share.saved_nicknames.includes(item.nickname))));
}

/** Publish a base/projection pair together; older reads cannot resurrect removed mounts. */
export function createLocationMenuSnapshotRefresh(
  publish: (snapshot: { entries: LocationStripItem[]; network: NetworkShares | null }) => void,
  reject: (error: unknown) => void,
) {
  let alive = true;
  let request = 0;
  let latestNetwork: NetworkShares | null = null;
  return {
    async refresh(network = latestNetwork): Promise<void> {
      if (!alive) return;
      latestNetwork = network;
      const current = ++request;
      try {
        const entries = await loadCachedLocationMenu();
        if (alive && current === request) publish({ entries, network });
      } catch (error) {
        if (alive && current === request) reject(error);
      }
    },
    dispose() { alive = false; request += 1; },
  };
}
