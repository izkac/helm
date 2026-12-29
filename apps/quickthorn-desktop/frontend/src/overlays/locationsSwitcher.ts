/**
 * The compact known-place switcher (N01).
 *
 * Locations answers one question — "which place I already know do I want, and
 * in which pane?" It is not a second network browser: exploration moved to the
 * pane's Network route. So this module only *reads* facts core already holds
 * (`Query::Locations`, `Query::Connections`, `Query::NetworkCatalogue`) and
 * never starts a probe, a discovery round or a capacity read. Opening the menu
 * must cost nothing.
 *
 * Identity is core's. Local drives are grouped by the platform's own
 * `LocationKind`, network endpoints by their canonical catalogue row, and the
 * two are deduplicated by the mount's location id so one endpoint is one row.
 */
import { displayPath } from "../nativePath";
import { query } from "../api";
import type { CoreCommandGateway } from "../coreCommandGateway";
import type {
  CatalogueMount,
  CatalogueRow,
  LocationKind,
  PaneSide,
  Query,
  QueryResult,
} from "../generated/api";
import { catalogueRowState } from "../panel/cataloguePanel";
import { locationProviderKind, type LocationStripItem } from "../panel/paneLocations";
import type { ProviderKind } from "../generated/api";

export type SwitcherGroupTitle = "This device" | "Git worktrees" | "Managed" | "Saved" | "Other connected";

/** What Enter on a row does. Every arm names an exact core target. */
export type SwitcherAction =
  | { kind: "open"; locationId: string }
  | { kind: "choose-mount"; candidates: CatalogueMount[] }
  | { kind: "connect"; nickname: string }
  | { kind: "none" };

export interface SwitcherRow {
  /** Stable key: the Location id, or the catalogue row id for an endpoint. */
  key: string;
  label: string;
  /** Second line — a root path, or `host · PROTOCOL`. */
  detail: string;
  /** One short state, at the right. Empty when there is nothing to say. */
  state: string;
  action: SwitcherAction;
  actionCopy: string;
  glyph: ProviderKind;
  /**
   * Capacity the platform already measured, or `null`. Never a made-up
   * "0 B free of 0 B", and never read for a network endpoint.
   */
  capacityCopy: string | null;
  usedRatio: number | null;
}

export interface SwitcherGroup {
  title: SwitcherGroupTitle;
  rows: SwitcherRow[];
}

/** Local drive kinds, as the platform classifies them — not as a path looks. */
const THIS_DEVICE_KINDS: readonly LocationKind[] = ["System", "Local"];

function protocolLabel(row: CatalogueRow): string {
  if (row.protocol === "smb") return "SMB";
  if (row.protocol === "sftp") return "SFTP";
  const scheme = row.address.split("://")[0] ?? "";
  return scheme === "" ? "Service" : scheme.toUpperCase();
}

/**
 * The row's typed primary action.
 *
 * A saved-but-disconnected endpoint is the whole point of a known-place
 * switcher, so it connects by its saved nickname — `connections.connect`
 * handles both an SFTP sign-in and a saved SMB mount. An endpoint with no
 * saved record has no name to connect by, so it stays inert here; exploring
 * it is the Network route's job.
 */
function endpointAction(row: CatalogueRow): SwitcherAction {
  if (row.mounts.length > 1) return { kind: "choose-mount", candidates: row.mounts };
  if (row.mounts.length === 1) return { kind: "open", locationId: row.mounts[0]!.location_id };
  const nickname = row.saved_nicknames[0];
  if (nickname != null) return { kind: "connect", nickname };
  return { kind: "none" };
}

/**
 * "Sign in" when Quickthorn owns the credentials, "Connect" when the OS does. An
 * open needs no word: the row itself is the button (UX-17, NW15).
 */
function endpointActionCopy(row: CatalogueRow, action: SwitcherAction): string {
  if (action.kind === "none") return "";
  if (action.kind !== "connect") return "";
  return row.capabilities.connect_supported ? "Sign in" : "Connect";
}

function endpointRow(row: CatalogueRow): SwitcherRow {
  const action = endpointAction(row);
  return {
    key: row.id,
    label: row.saved_nicknames[0] ?? row.label,
    detail: row.address || `${row.host} · ${protocolLabel(row)}`,
    // Reuse the catalogue's own state rule so the switcher and the pane can
    // never disagree about whether something is connected.
    state: catalogueRowState(row).text,
    action,
    actionCopy: endpointActionCopy(row, action),
    glyph: row.protocol === "sftp" ? "Sftp" : "Network",
    capacityCopy: null,
    usedRatio: null,
  };
}

/** `C:`, `C:\` and `/C` name the same drive: compare without separators. */
function sameDriveName(label: string, path: string): boolean {
  const bare = (text: string) => text.replace(/[\\/]+$/, "").replace(/^\//, "").replace(/:$/, "").toLocaleLowerCase();
  return bare(label) === bare(path);
}

function worktreeRow(item: Extract<LocationStripItem, { action: "open" }>): SwitcherRow {
  const missing = item.availability === "Unavailable";
  return {
    key: item.locationId,
    label: item.label,
    detail: displayPath(item.root),
    state: missing ? "Missing" : "",
    action: missing ? { kind: "none" } : { kind: "open", locationId: item.locationIdForOpen },
    actionCopy: "",
    glyph: locationProviderKind(item.kind),
    capacityCopy: null,
    usedRatio: null,
  };
}

function deviceRow(item: Extract<LocationStripItem, { action: "open" }>): SwitcherRow {
  // `capacityPresentation` reports "Space unknown" when the platform measured
  // nothing; that is a non-answer, not a number, so the row carries none.
  const measured = item.totalBytes != null && item.availableBytes != null;
  return {
    key: item.locationId,
    label: item.label,
    // A drive labelled `C:` does not repeat itself as `C:\` / `/C` (NW15).
    detail: sameDriveName(item.label, item.root) ? "" : displayPath(item.root),
    state: item.availability === "Available" ? "" : item.availabilityCopy,
    action: { kind: "open", locationId: item.locationIdForOpen },
    actionCopy: "",
    glyph: locationProviderKind(item.kind),
    capacityCopy: measured ? item.capacityCopy : null,
    usedRatio: measured ? item.usedRatio : null,
  };
}

function connectionRow(item: Exclude<LocationStripItem, { action: "open" }>): SwitcherRow {
  return {
    key: item.locationId,
    label: item.label,
    detail: item.availabilityCopy,
    state: item.action === "none" ? "Connected" : "Not connected",
    action: item.action === "connect" ? { kind: "connect", nickname: item.nickname } : { kind: "none" },
    actionCopy: item.action === "connect" ? "Connect" : "",
    glyph: "Sftp",
    capacityCopy: null,
    usedRatio: null,
  };
}

function matches(row: SwitcherRow, needle: string): boolean {
  if (needle === "") return true;
  return [row.label, row.detail].some((value) => value.toLocaleLowerCase().includes(needle));
}

/**
 * Group the known places, deduplicated by endpoint.
 *
 * A saved endpoint appears once even when it is also mounted, and the mount's
 * own Location row is dropped rather than repeated. `Other connected` is only
 * produced when there is actually something in it.
 */
export function composeSwitcherGroups(input: {
  locations: readonly LocationStripItem[];
  catalogue: readonly CatalogueRow[];
  filter: string;
}): SwitcherGroup[] {
  const needle = input.filter.trim().toLocaleLowerCase();
  // Every location id an endpoint row already speaks for.
  const claimed = new Set(input.catalogue.flatMap((row) => row.mounts.map((mount) => mount.location_id)));
  const savedNicknames = new Set(input.catalogue.flatMap((row) => row.saved_nicknames));

  const device: SwitcherRow[] = [];
  const worktrees: SwitcherRow[] = [];
  const managed: SwitcherRow[] = [];
  const connections: SwitcherRow[] = [];
  const otherLocal: SwitcherRow[] = [];
  for (const item of input.locations) {
    if (item.action === "open") {
      if (claimed.has(item.locationIdForOpen)) continue;
      if (item.kind === "GitWorktree") worktrees.push(worktreeRow(item));
      else if (item.kind === "Managed") managed.push(deviceRow(item));
      else if (THIS_DEVICE_KINDS.includes(item.kind)) device.push(deviceRow(item));
      else otherLocal.push(deviceRow(item));
      continue;
    }
    if (claimed.has(item.locationId)) continue;
    if ("nickname" in item && savedNicknames.has(item.nickname)) continue;
    connections.push(connectionRow(item));
  }

  const saved: SwitcherRow[] = [];
  const other: SwitcherRow[] = [];
  for (const row of input.catalogue) {
    (row.saved_nicknames.length > 0 ? saved : other).push(endpointRow(row));
  }

  const composed: SwitcherGroup[] = [
    { title: "This device", rows: device },
    { title: "Git worktrees", rows: worktrees },
    { title: "Managed", rows: managed },
    { title: "Saved", rows: [...saved, ...connections] },
    { title: "Other connected", rows: [...other.filter((row) => row.action.kind !== "none"), ...otherLocal] },
  ];
  return composed
    .map((group) => ({ title: group.title, rows: group.rows.filter((row) => matches(row, needle)) }))
    .filter((group) => group.rows.length > 0);
}

export type SwitcherActionId = "trash" | "manage" | "browse" | "connect";

/** The menu's own actions, in the order the menu draws them. */
const SWITCHER_ACTIONS: readonly { id: SwitcherActionId; label: string }[] = [
  { id: "trash", label: "Trash" },
  { id: "manage", label: "Manage saved locations" },
  { id: "browse", label: "Browse network" },
  { id: "connect", label: "Connect to server…" },
];

/**
 * The actions the typed filter leaves on offer.
 *
 * They are filtered like any row, so typing "conn" reaches Connect to server
 * and a filter that matches nothing leaves Enter with nothing to open
 * (review 2026-11-19, NW4).
 */
export function matchSwitcherActions(filter: string): SwitcherActionId[] {
  const needle = filter.trim().toLocaleLowerCase();
  return SWITCHER_ACTIONS
    .filter((action) => action.label.toLocaleLowerCase().includes(needle))
    .map((action) => action.id);
}

/** The full, untruncated name plus the facts the row shows beside it. */
export function switcherRowAriaLabel(row: SwitcherRow): string {
  const parts = [row.detail, row.capacityCopy, row.state].filter((part): part is string => part != null && part !== "");
  return `${row.label}: ${parts.join("; ")}`;
}

export interface SwitcherBounds {
  truncated: boolean;
  retainedTotal: number;
  matchedTotal: number;
}

/**
 * What the search actually covered.
 *
 * Core filters inside retained data; when its caches were capped, matches may
 * exist that were never searched. Saying so — and pointing at the browser that
 * can go further — is the honest alternative to implying completeness.
 */
export function switcherBoundsCopy(bounds: SwitcherBounds, _filter: string): string | null {
  if (!bounds.truncated) return null;
  return `Showing ${bounds.matchedTotal} of ${bounds.retainedTotal} retained locations. `
    + "Browse network to search beyond them.";
}

export interface SwitcherSnapshot {
  locations: LocationStripItem[];
  catalogue: CatalogueRow[];
  bounds: SwitcherBounds;
}

export interface SwitcherDeps {
  queryCore?: (value: Query) => Promise<QueryResult>;
  commandGateway: Pick<CoreCommandGateway, "execute">;
}

/**
 * Read every fact the switcher shows — queries only.
 *
 * No `locations.list { refresh: true }`, no `locations.discover`, no capacity
 * hydration: opening this menu must not cost a network round trip or a drive
 * probe, which is exactly what the old expanded browser did.
 */
export async function loadSwitcherSnapshot(deps: SwitcherDeps): Promise<SwitcherSnapshot> {
  const queryCore = deps.queryCore ?? query;
  const { composeLocationStrip } = await import("../panel/paneLocations");
  const locationsResult = await queryCore("Locations");
  if (!("Locations" in locationsResult)) throw new Error("Could not read locations.");
  const connectionsResult = await queryCore("Connections");
  if (!("Connections" in connectionsResult)) throw new Error("Could not read saved locations.");
  const catalogueResult = await queryCore({
    NetworkCatalogue: { view: "saved_connected", query: { filter: "", offset: 0 } },
  });
  if (!("NetworkCatalogue" in catalogueResult)) throw new Error("Could not read the network catalogue.");
  const page = catalogueResult.NetworkCatalogue;
  return {
    locations: composeLocationStrip(locationsResult.Locations, connectionsResult.Connections),
    catalogue: page.status === "window" ? page.rows : [],
    bounds: page.status === "window"
      ? { truncated: page.truncated, retainedTotal: page.retained_total, matchedTotal: page.matched_total }
      : { truncated: false, retainedTotal: 0, matchedTotal: 0 },
  };
}

export type SwitcherOpenOutcome =
  | { kind: "opened" }
  | { kind: "connected" }
  | { kind: "choose-mount"; candidates: CatalogueMount[] }
  | { kind: "none" };

/** Open exactly this row's place, in exactly the pane that opened the menu. */
export async function openSwitcherRow(
  row: SwitcherRow,
  pane: PaneSide,
  gateway: Pick<CoreCommandGateway, "execute">,
): Promise<SwitcherOpenOutcome> {
  const action = row.action;
  if (action.kind === "open") {
    await gateway.execute("locations.open", { id: action.locationId, pane });
    return { kind: "opened" };
  }
  if (action.kind === "connect") {
    await gateway.execute("connections.connect", { nickname: action.nickname, pane });
    return { kind: "connected" };
  }
  if (action.kind === "choose-mount") return { kind: "choose-mount", candidates: action.candidates };
  return { kind: "none" };
}

/** Browse network: show the Network view in the invoking pane's active tab. */
export async function browseNetworkInPane(
  pane: PaneSide,
  gateway: Pick<CoreCommandGateway, "execute">,
): Promise<void> {
  await gateway.execute("locations.browse_network", { pane });
}
