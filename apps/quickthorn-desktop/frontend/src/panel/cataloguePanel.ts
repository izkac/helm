/**
 * Catalogue route model and orchestration.
 *
 * A Network or Server pane tab owns a typed core route, not a fake directory.
 * Everything visible here is a projection of facts core already holds:
 * `Query::NetworkCatalogue` for endpoints, `Query::DiscoveryStatus` for the
 * shared worker's round, `Query::NetworkShares` for one server's known shares.
 * Nothing in this module probes the network, reads capacity, or decides on its
 * own what an endpoint supports — capabilities come from the row.
 *
 * Every mutation goes through the workspace-wide {@link CoreCommandGateway}:
 * `Command::NavigateRoute`, `Command::SetCatalogueCursor`, and the registered
 * `locations.*` commands. Rendering lives in `CataloguePanel.tsx`.
 */
import { query } from "../api";
import type { CoreCommandGateway } from "../coreCommandGateway";
import type {
  CatalogueMount,
  CatalogueResult,
  CatalogueRow,
  ConnectionInfo,
  DiscoveryError,
  DiscoveryStatusSnapshot,
  NetworkRouteView,
  NetworkServer,
  NetworkShare,
  NetworkShares,
  PaneRoute,
  PaneSide,
  Query,
  QueryResult,
} from "../generated/api";
import {
  isServerBrowsing,
  loadNetworkShares,
  nextShareBrowseRequestId,
  readOpenOutcomes,
} from "../overlays/networkShares";
import { openSmbMountAssistance, type SmbOpenOutcomeRead } from "../overlays/smbMount";
import type { ProviderKind } from "../generated/api";

/** Bound passed to explicit share enumeration (`locations.browse_shares`).
 *  Matches core/platform `SmbRequest::default()` (15 s) so cold `.local` mDNS
 *  lookups on Windows finish instead of timing out before returning auth errors. */
export const CATALOGUE_BROWSE_TIMEOUT_MS = 15_000;

/** Whether a server share-browse error is likely resolved by OS sign-in, so
 *  the error banner promotes `Sign in…` as the primary action. */
export function prefersSignInAction(error: string | null): boolean {
  if (!error) return false;
  const lower = error.toLowerCase();
  return (
    lower.includes("sign in") ||
    lower.includes("denied permission") ||
    lower.includes("access is denied")
  );
}

export type CatalogueTone = "connected" | "idle" | "nearby" | "seen" | "attention";

export interface CatalogueRowState {
  text: string;
  tone: CatalogueTone;
}

/**
 * One short state per row, selected from independent facts.
 *
 * A mount is the strongest fact: an endpoint that discovery stopped
 * advertising is still Connected. Absence of an observation is never an
 * outage, and an advertisement is never "Online".
 */
export function catalogueRowState(row: CatalogueRow): CatalogueRowState {
  if (row.mounts.length > 0) {
    return { text: "Connected", tone: "connected" };
  }
  if (row.observation === "found_nearby") {
    return { text: "Found nearby", tone: "nearby" };
  }
  if (row.observation === "previously_seen") {
    return { text: "Previously seen", tone: "seen" };
  }
  return { text: "Not connected", tone: "idle" };
}

/** Display spellings for the schemes core builds catalogue addresses from. */
const SCHEME_LABELS: Record<string, string> = {
  smb: "SMB",
  sftp: "SFTP",
  nfs: "NFS",
  afp: "AFP",
  ftp: "FTP",
  ftps: "FTPS",
  "ftps-implicit": "FTPS (implicit)",
  dav: "WebDAV (unencrypted)",
  davs: "WebDAV",
  webdav: "WebDAV",
  webdavs: "WebDAV (secure)",
  http: "HTTP",
  https: "HTTPS",
  // A WS-Discovery Publication Services machine: a known computer, with no
  // browsable service advertised. `quickthorn_platform::discovery::ws_discovery`
  // spells the service type, and it is not a protocol a person types.
  "ws-discovery:pub-computer": "Computer",
};

/** The scheme core built the canonical address from — raw, for details and titles. */
export function catalogueTypeScheme(row: CatalogueRow): string {
  if (row.protocol === "smb") return "smb";
  if (row.protocol === "sftp") return "sftp";
  return row.address.split("://")[0]?.toLowerCase() ?? "";
}

/**
 * The row's type, read from core's own protocol classification and the scheme
 * core put in the canonical address. Never guessed from a friendly label.
 */
export function catalogueTypeLabel(row: CatalogueRow): string {
  const scheme = catalogueTypeScheme(row);
  const known = SCHEME_LABELS[scheme];
  if (known != null) return known;
  if (scheme === "") return "Service";
  // An unmapped service type still reads as a name, never as the wire string:
  // `foo:bar-baz` becomes "Foo", and the raw value stays in the row's title.
  const head = scheme.split(":")[0] ?? scheme;
  return head.length <= 5 ? head.toUpperCase() : head.charAt(0).toUpperCase() + head.slice(1);
}

/**
 * Use the shared Phosphor artwork: a computer for SFTP, storage for SMB
 * endpoints, and a network tree for browsable servers. These are visual
 * glyph keys, not changes to the endpoint's provider kind.
 */
export function catalogueRowGlyph(row: CatalogueRow): ProviderKind {
  if (row.protocol === "sftp") return "System";
  if (row.protocol === "external") return "Unknown";
  if (row.protocol === "smb" && row.share != null) return "Sftp";
  return "Network";
}

/**
 * What the middle column is called.
 *
 * Saved & connected lists endpoints Quickthorn has a relationship with, so the
 * column is their Type; Nearby lists advertisements, where the only thing
 * known is the protocol.
 */
export function catalogueTypeHeading(view: NetworkRouteView): string {
  return view === "nearby" ? "Protocol" : "Type";
}

/** Second line of the name cell: host, and the exact share when there is one. */
export function catalogueRowSecondary(row: CatalogueRow): string {
  return row.share == null || row.share === "" ? row.host : `${row.host}/${row.share}`;
}

/** Full, untruncated name plus type and state, for the row's accessible name. */
export function catalogueRowAriaLabel(row: CatalogueRow): string {
  return `${row.label}, ${catalogueTypeLabel(row)}, ${catalogueRowSecondary(row)}, ${catalogueRowState(row).text}`;
}

export type DiscoveryPresentationKind =
  | "idle"
  | "looking"
  | "empty"
  | "complete"
  | "partial"
  | "unavailable";

export interface DiscoveryPresentation {
  kind: DiscoveryPresentationKind;
  text: string;
  detail: string;
  errors: DiscoveryError[];
}

/**
 * A completed empty round, a partial failure and a missing helper are three
 * different things; none of them says the network is offline.
 */
export function discoveryPresentation(snapshot: DiscoveryStatusSnapshot): DiscoveryPresentation {
  const status = snapshot.status;
  switch (status.state) {
    case "looking":
      return { kind: "looking", text: "Looking for servers…", detail: "", errors: [] };
    case "complete":
      return status.empty
        ? {
          kind: "empty",
          text: "No servers found nearby",
          detail: "You can still connect using a server address.",
          errors: [],
        }
        : { kind: "complete", text: "Discovery complete", detail: "", errors: [] };
    case "partial":
      return {
        kind: "partial",
        text: "Some discovery methods are unavailable.",
        detail: "",
        errors: status.errors,
      };
    case "unavailable":
      return { kind: "unavailable", text: "Discovery is unavailable.", detail: status.reason, errors: [] };
    default:
      return { kind: "idle", text: "", detail: "", errors: [] };
  }
}

/** Move the cursor by stable row id, clamped at both ends. */
export function moveCatalogueCursor(
  rows: readonly CatalogueRow[],
  current: string | null,
  delta: number,
): string | null {
  if (rows.length === 0) return null;
  const index = rows.findIndex((row) => row.id === current);
  if (index < 0) return rows[delta < 0 ? rows.length - 1 : 0]!.id;
  const next = Math.min(rows.length - 1, Math.max(0, index + delta));
  return rows[next]!.id;
}

/**
 * Where the cursor belongs after a refresh.
 *
 * The endpoint id wins whenever it survived — order and generation changes
 * must not move the cursor. Only when the endpoint is genuinely gone does the
 * previous position decide, so focus lands beside where the user was.
 */
export function resolveCatalogueCursor(
  rows: readonly CatalogueRow[],
  previousId: string | null,
  previousIndex: number,
): string | null {
  if (rows.length === 0) return null;
  if (previousId != null && rows.some((row) => row.id === previousId)) return previousId;
  return rows[Math.min(rows.length - 1, Math.max(0, previousIndex))]!.id;
}

export type CatalogueWindow = Extract<CatalogueResult, { status: "window" }>;

export interface CatalogueProjection {
  view: NetworkRouteView;
  rows: CatalogueRow[];
  generation: number;
  retainedTotal: number;
  matchedTotal: number;
  /** Source caches were capped, so matches may exist outside retained data. */
  truncated: boolean;
}

/** What the row's typed primary action turned out to be. */
export type CatalogueActivation =
  | { kind: "opened" }
  | { kind: "navigated" }
  | { kind: "choose-mount"; candidates: CatalogueMount[] }
  | { kind: "connect-setup"; row: CatalogueRow }
  | { kind: "unsupported"; reason: string; address: string }
  | { kind: "busy" };

export interface CatalogueControllerDeps {
  pane: PaneSide;
  /** This view's discovery interest; Stop search abandons only this one. */
  subscriber: number;
  queryCore?: typeof query;
  commandGateway: Pick<CoreCommandGateway, "dispatch" | "execute">;
  publish: (projection: CatalogueProjection) => void;
  /** Finished off-lock opens; injectable so a test can script a refusal. */
  readOutcomes?: SmbOpenOutcomeRead;
  /** Poll delay for the off-lock wait; a test collapses it. */
  wait?: (ms: number) => Promise<void>;
}

function networkRoute(view: NetworkRouteView, filter: string, cursor: string | null): PaneRoute {
  return { kind: "network", view, filter, cursor };
}

/**
 * Own one catalogue pane's reads and typed actions.
 *
 * Reads are plain queries (they never mutate); every action is a command on
 * the shared gateway, so a catalogue pane cannot overtake the workspace's
 * command order.
 */
export function createCatalogueController(deps: CatalogueControllerDeps) {
  const queryCore = deps.queryCore ?? query;
  const readOutcomes = deps.readOutcomes ?? readOpenOutcomes;
  let acting = false;
  let refreshing: Promise<void> | null = null;

  async function readWindow(
    view: NetworkRouteView,
    filter: string,
    generation?: number,
  ): Promise<CatalogueWindow> {
    const result = await queryCore({
      NetworkCatalogue: {
        view,
        query: { filter, offset: 0, ...(generation == null ? {} : { generation }) },
      },
    });
    if (!("NetworkCatalogue" in result)) throw new Error("Could not read the network catalogue.");
    const answer = result.NetworkCatalogue;
    // A re-anchor is data, not an error: page against the generation core just
    // named rather than stitching two incompatible pages together.
    if (answer.status === "re_anchor") return readWindow(view, filter, answer.generation);
    return answer;
  }

  /**
   * Open exactly this mount in the invoking pane.
   *
   * A closed-over function, not a method: `activate` calls it, and a caller
   * that destructures the controller must not break that call.
   */
  async function openMount(locationId: string): Promise<CatalogueActivation> {
    if (acting) return { kind: "busy" };
    acting = true;
    try {
      await deps.commandGateway.execute("locations.open", { id: locationId, pane: deps.pane });
      return { kind: "opened" };
    } finally {
      acting = false;
    }
  }

  /**
   * Drill into a server, whatever its shares are doing.
   *
   * NETWORKING: an SMB server stays reachable through a share's Browse server
   * action even while its shares are mounted — so this is a route change, not
   * the row's primary action.
   */
  async function browseServer(host: string): Promise<void> {
    await deps.commandGateway.dispatch({
      NavigateRoute: { pane: deps.pane, route: { kind: "server", host, filter: "", cursor: null } },
    });
  }

  /**
   * Open one exact share, whatever state it is in.
   *
   * `locations.open_smb_assist` covers all three cases core distinguishes: no
   * mount (ask the OS), exactly one (open it, no OS round trip), several
   * (refuse with `AmbiguousMount` carrying the real roots and labels). The
   * frontend must not decide any of that for it — and must not invent mount
   * candidates of its own.
   *
   * The OS wait runs off the workspace lock, so the command returns before the
   * operating system answers: the refusal a dismissed sign-in produces only
   * becomes visible by claiming this pane's finished outcome.
   */
  async function openShare(host: string, share: string): Promise<CatalogueActivation> {
    if (acting) return { kind: "busy" };
    acting = true;
    try {
      await openSmbMountAssistance(
        host,
        share,
        (id, args) => deps.commandGateway.execute(id, args),
        deps.pane,
        readOutcomes,
        deps.wait,
      );
      return { kind: "opened" };
    } finally {
      acting = false;
    }
  }

  /** What is being typed, until the user finishes. Typing is not navigation. */
  let draft: string | null = null;

  return {
    /** Read independent, bounded sections. Neither query starts discovery. */
    async sections(filter: string) {
      const [known, nearby] = await Promise.all([
        readWindow("saved_connected", filter), readWindow("nearby", filter),
      ]);
      const seen = new Set(known.rows.map(row => row.id));
      const machines = new Map<string, CatalogueRow[]>();
      for (const row of nearby.rows) {
        if (seen.has(row.id)) continue;
        seen.add(row.id);
        // The host is canonical in the API. Never merge by display name or alias.
        const key = row.host || row.id;
        const services = machines.get(key) ?? [];
        if (row.capabilities.browsable_server ||
          (row.capabilities.connect_supported && !services[0]?.capabilities.browsable_server &&
           !services[0]?.capabilities.connect_supported)) services.unshift(row);
        else services.push(row);
        machines.set(key, services);
      }
      return {
        saved: known.rows.filter(row => row.saved_nicknames.length > 0),
        connected: known.rows.filter(row => !row.saved_nicknames.length),
        machines,
        truncated: [known, nearby].some(page => page.truncated || page.matched_total > page.rows.length),
      };
    },

    /** Read this route's bounded window and publish it. */
    async refresh(route: PaneRoute, generation?: number): Promise<void> {
      if (route.kind !== "network") return;
      const view = route.view;
      const filter = route.filter ?? "";
      const page = await readWindow(view, filter, generation);
      deps.publish({
        view: page.view,
        rows: page.rows,
        generation: page.generation,
        retainedTotal: page.retained_total,
        matchedTotal: page.matched_total,
        truncated: page.truncated,
      });
    },

    /** Read the shared worker's bounded snapshot; never starts a probe. */
    async readDiscovery(): Promise<DiscoveryStatusSnapshot> {
      const result = await queryCore({ DiscoveryStatus: { subscriber: deps.subscriber } });
      if (!("DiscoveryStatus" in result)) throw new Error("Could not read discovery status.");
      return result.DiscoveryStatus;
    },

    /** The two-tab control is a route change, so Back leads through it. */
    async selectView(view: NetworkRouteView, route: PaneRoute): Promise<void> {
      if (route.kind !== "network" || route.view === view) return;
      await deps.commandGateway.dispatch({
        NavigateRoute: { pane: deps.pane, route: networkRoute(view, route.filter ?? "", route.cursor ?? null) },
      });
    },

    /** Hold what is being typed; issues nothing. */
    draftFilter(value: string): void {
      draft = value;
    },

    /** What is held but not committed, if anything. */
    pendingFilter(): string | null {
      return draft;
    },

    /**
     * The filter the user finished — one route change, not one per keystroke.
     *
     * A `NavigateRoute` per character would push every intermediate string
     * onto the tab's typed history, so Back would walk backwards through the
     * typing instead of leaving the view.
     */
    async commitFilter(filter: string, route: PaneRoute): Promise<void> {
      draft = null;
      if (route.kind === "server") {
        if ((route.filter ?? "") === filter) return;
        await deps.commandGateway.dispatch({
          NavigateRoute: {
            pane: deps.pane,
            route: { kind: "server", host: route.host, filter, cursor: route.cursor ?? null },
          },
        });
        return;
      }
      if (route.kind !== "network" || (route.filter ?? "") === filter) return;
      await deps.commandGateway.dispatch({
        NavigateRoute: { pane: deps.pane, route: networkRoute(route.view, filter, route.cursor ?? null) },
      });
    },

    async setCursor(cursor: string | null): Promise<void> {
      await deps.commandGateway.dispatch({ SetCatalogueCursor: { pane: deps.pane, cursor } });
    },

    /** One coalesced bounded round for this view. */
    async refreshDiscovery(): Promise<void> {
      if (refreshing) return refreshing;
      refreshing = deps.commandGateway
        .execute("locations.refresh_discovery", { subscriber: deps.subscriber })
        .then(() => undefined)
        .finally(() => { refreshing = null; });
      return refreshing;
    },

    /** Drops only this view's interest; other subscribers still get the round. */
    async stopDiscovery(): Promise<void> {
      await deps.commandGateway.execute("locations.stop_discovery", { subscriber: deps.subscriber });
    },

    /** Ask core for one bounded enumeration of this server's shares. */
    async browseShares(server: NetworkServer): Promise<void> {
      await deps.commandGateway.execute("locations.browse_shares", {
        host: server.host,
        request_id: nextShareBrowseRequestId(server),
        timeout_ms: CATALOGUE_BROWSE_TIMEOUT_MS,
        max_results: 128,
      });
    },

    /** Read the known-share projection; reading never enumerates. */
    readShares(): Promise<NetworkShares> {
      return deps.queryCore == null ? loadNetworkShares() : loadNetworkShares(deps.queryCore);
    },

    openMount,
    openShare,
    browseServer,

    /**
     * The row's typed primary action.
     *
     * Capability facts decide, not the protocol name: an endpoint without a
     * supported connect never gets a Connect, and more than one mount is an
     * explicit question rather than an arbitrary pick.
     */
    async activate(row: CatalogueRow): Promise<CatalogueActivation> {
      if (acting) return { kind: "busy" };
      if (row.mounts.length > 1) return { kind: "choose-mount", candidates: row.mounts };
      if (row.mounts.length === 1) return openMount(row.mounts[0]!.location_id);
      if (row.capabilities.browsable_server) {
        acting = true;
        try {
          await deps.commandGateway.dispatch({
            NavigateRoute: {
              pane: deps.pane,
              route: { kind: "server", host: row.host, filter: "", cursor: null },
            },
          });
          return { kind: "navigated" };
        } finally {
          acting = false;
        }
      }
      if (row.capabilities.connect_supported) return { kind: "connect-setup", row };
      return {
        kind: "unsupported",
        reason: row.capabilities.reason ?? "Quickthorn cannot connect to this service.",
        address: row.address,
      };
    },
  };
}

export interface ShareRowState {
  text: string;
  tone: CatalogueTone;
}

/** One Status column for a share: mounted first, then the saved fact. */
export function shareRowState(share: NetworkShare): ShareRowState {
  const saved = share.saved_nicknames.length > 0 ? " · Saved" : "";
  return share.mounts.length > 0
    ? { text: `Connected${saved}`, tone: "connected" }
    : { text: `Not connected${saved}`, tone: "idle" };
}

/** Accessible name for a share row; the canonical address stays in details. */
export function shareRowAriaLabel(share: NetworkShare): string {
  return `${share.share}, ${shareRowState(share).text}`;
}

/** Stable test hook for the two-tab control's buttons. */
export function catalogueViewTestId(view: NetworkRouteView): string {
  return `catalogue-view-${view}`;
}

/** Stable test hook for one catalogue row's overflow trigger. */
export function catalogueRowMenuTestId(id: string): string {
  return `catalogue-row-menu-${id}`;
}

export type CatalogueEmptyKind = "empty" | "no-matches" | "unavailable" | "none-yet";

export interface CatalogueEmptyState {
  kind: CatalogueEmptyKind;
  title: string;
  hint: string;
  /** The only actions this state offers; nothing else is drawn. */
  actions: ("connect" | "refresh" | "clear-filter")[];
}

/**
 * Which nothing-to-show state this is — or `null` when there is something.
 *
 * These four are deliberately not one state. A filter with no matches is the
 * filter's problem; a completed empty round is a success; a missing helper is
 * the platform's; and rows that survived a partial failure must stay visible
 * rather than being replaced by any of them.
 */
export function catalogueEmptyState(input: {
  rows: readonly CatalogueRow[];
  filter: string;
  discovery: DiscoveryPresentation;
}): CatalogueEmptyState | null {
  if (input.rows.length > 0) return null;
  if (input.filter.trim() !== "") {
    return {
      kind: "no-matches",
      title: "No locations match this filter",
      hint: "Only retained results are searched.",
      actions: ["clear-filter"],
    };
  }
  if (input.discovery.kind === "unavailable") {
    return { kind: "unavailable", title: input.discovery.text, hint: input.discovery.detail, actions: ["connect"] };
  }
  if (input.discovery.kind === "empty") {
    return { kind: "empty", title: input.discovery.text, hint: input.discovery.detail, actions: ["connect", "refresh"] };
  }
  return {
    kind: "none-yet",
    title: "No network locations yet",
    hint: "Connect using a server address, or search for nearby servers.",
    actions: ["connect", "refresh"],
  };
}

export interface ShareViewState {
  /** Retained known shares, filtered within what core kept. */
  shares: NetworkShare[];
  filtered: boolean;
  /** The last browse's typed failure, when it failed or was cancelled. */
  error: string | null;
  /** Core is still enumerating; nothing here is a final answer yet. */
  pending: boolean;
  /** The listing is known to be short of the server's real share set. */
  incomplete: boolean;
  /** A browse that actually finished and actually found nothing. */
  emptySuccess: boolean;
  retryEnabled: boolean;
  retryReason: string | null;
  manualEntryEnabled: boolean;
  rowMenusEnabled: boolean;
}

/**
 * One server's share view.
 *
 * A failed or cancelled enumeration keeps every share core already knew and
 * says the listing is incomplete; it never becomes a successful empty result,
 * and it never takes the row menus away — Disconnect and Copy address still
 * apply to the mounts that exist.
 */
export function shareViewState(
  server: NetworkServer | null,
  snapshot: NetworkShares | null,
  filter: string,
): ShareViewState {
  const needle = filter.trim().toLocaleLowerCase();
  const known = server?.shares ?? [];
  const browseSupported = snapshot?.browse_supported ?? false;
  // One reader of core's pending marker, shared with the setup dialog.
  const pending = server != null && isServerBrowsing(snapshot, server.host);
  const error = server?.browse?.error ?? null;
  const truncated = (server?.truncated ?? false) || (server?.browse?.truncated ?? false);
  return {
    shares: known.filter((share) => share.share.toLocaleLowerCase().includes(needle)),
    filtered: needle !== "",
    error,
    pending,
    incomplete: !pending && (error != null || truncated),
    emptySuccess: !pending && error == null && known.length === 0 && server?.browse != null,
    retryEnabled: browseSupported && !pending && server != null,
    retryReason: browseSupported ? null : snapshot?.browse_reason ?? null,
    manualEntryEnabled: true,
    rowMenusEnabled: true,
  };
}

/**
 * Whether opening a server page should list its shares without being asked.
 *
 * Only for a server core has never listed: a finished, failed or running
 * listing is left as it is, so the page never loops on a refusal (review
 * 2026-11-19, NW9).
 */
export function shouldAutoBrowseShares(
  host: string,
  snapshot: NetworkShares | null,
): boolean {
  if (snapshot == null || !snapshot.browse_supported) return false;
  return snapshot.servers.find((item) => item.host === host)?.browse == null;
}

/**
 * The Nearby footer.
 *
 * Every number here is counted from the rows' own `observation`; none is
 * inferred. A finished round that found nothing names itself, a round whose
 * rows are all current counts services, and a mix says which is which — so a
 * stale row can never pass for a fresh one.
 */
export function nearbyFooter(
  rows: readonly CatalogueRow[],
  discovery: DiscoveryPresentation,
): string {
  const found = rows.filter((row) => row.observation === "found_nearby").length;
  const seen = rows.filter((row) => row.observation === "previously_seen").length;
  if (rows.length === 0 && (discovery.kind === "empty" || discovery.kind === "complete")) {
    return "Discovery complete · 0 servers";
  }
  if (seen > 0) return `${found} found · ${seen} previously seen`;
  return `${rows.length} ${rows.length === 1 ? "service" : "services"}`;
}

export interface UnsupportedRowDetail {
  title: string;
  reason: string;
  address: string;
  actions: "copy-address"[];
}

/**
 * The capability explanation for a service Quickthorn cannot reach.
 *
 * Derived only from the row's capability facts: no Connect is offered, and
 * nothing is launched. `null` whenever Quickthorn can actually browse or connect.
 */
/** The saved record with this name, read fresh so its id is current. */
export async function readSavedRecord(
  nickname: string,
  queryCore: (value: Query) => Promise<QueryResult> = query,
): Promise<ConnectionInfo> {
  const result = await queryCore("Connections");
  const record = "Connections" in result
    ? result.Connections.find((entry) => entry.nickname === nickname)
    : undefined;
  if (record == null) throw new Error("This saved location no longer exists.");
  return record;
}

export type CatalogueRowAction = "connect" | "edit" | "forget" | "save";

/**
 * What a row's menu offers beyond Open, Browse, Details and Copy address
 * (review 2026-11-19, NW6).
 *
 * Connect only where activating the row would open the connect form. Edit and
 * Forget only when the row stands for exactly one saved record, so the menu
 * never guesses which one. Save for a server Quickthorn can use that is not saved.
 */
export function catalogueRowActions(row: CatalogueRow): CatalogueRowAction[] {
  const actions: CatalogueRowAction[] = [];
  const { connect_supported, browsable_server } = row.capabilities;
  if (row.mounts.length === 0 && connect_supported && !browsable_server) actions.push("connect");
  if (row.saved_nicknames.length === 1) actions.push("edit", "forget");
  else if (row.saved_nicknames.length === 0 && (["sftp","smb","ftp","ftps","webdav"].includes(row.protocol))) {
    actions.push("save");
  }
  return actions;
}

export function unsupportedRowDetail(row: CatalogueRow): UnsupportedRowDetail | null {
  if (row.capabilities.connect_supported || row.capabilities.browsable_server) return null;
  return {
    title: `${catalogueTypeLabel(row)} is not supported in Quickthorn`,
    reason: row.capabilities.reason ?? "Quickthorn cannot connect to this service.",
    address: row.address,
    actions: ["copy-address"],
  };
}
