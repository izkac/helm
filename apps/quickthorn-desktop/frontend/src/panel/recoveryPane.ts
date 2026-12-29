/**
 * Pure recovery-pane projections (workspace-network-recovery, tasks 5.1/5.2 —
 * N13 retry banner and N14 unavailable pane).
 *
 * Everything here is arithmetic over wire shapes so the DOM components
 * (`UnavailablePanel.tsx`, `RecoveryBanner.tsx`, the `main.tsx` dispatch)
 * stay glue, and so the cause→presentation mapping is unit-tested without a
 * DOM (vitest runs in `node` — see `vite.config.ts`).
 *
 * Two wire facts shape what this module does NOT do:
 *
 * - `Query::ListWindow` refuses an Unavailable tab with a typed
 *   `UnavailableRoute` error (`crates/quickthorn-core/src/workspace/find.rs` ends in
 *   `Tab::file?`), and `Query::PaneChrome` refuses the same way
 *   (`crates/quickthorn-core/src/workspace/chrome.rs`). No cached row crosses the
 *   wire — `has_cached_context` is a boolean, never rows. So the N14 pane can
 *   label retained context honestly but cannot render the dimmed stale
 *   listing the mockup suggests, and its breadcrumbs are rebuilt here from
 *   the route's own path + endpoint identity rather than read from
 *   `PaneChromeSnapshot`.
 * - `RemoteRouteIdentity` carries no saved nickname. The chip label and the
 *   Retry plan both come from matching the identity against
 *   `Query::Connections` — exact endpoint fields only, never a fuzzy match.
 */
import type {
  ConnectionInfo,
  LocationInfo,
  PaneRoute,
  PaneSide,
  ProviderRecoveryRef,
  RecoveryStopResult,
  RecoveryTabSnapshot,
  RemoteRouteIdentity,
  UnavailableCause,
} from "../generated/api";

export type UnavailableRoute = Extract<PaneRoute, { kind: "unavailable" }>;

/** Narrow a tab's route to the Unavailable variant, or null. */
export function unavailableRoute(route: PaneRoute): UnavailableRoute | null {
  return route.kind === "unavailable" ? route : null;
}

/** The snapshot row for exactly this tab, or null when core reports none. */
export function findRecoveryRow(
  rows: readonly RecoveryTabSnapshot[],
  pane: PaneSide,
  tab: number,
): RecoveryTabSnapshot | null {
  return rows.find((row) => row.pane === pane && row.tab === tab) ?? null;
}

/**
 * The live provider retry a row carries, or null. Present on both row kinds:
 * a live `file` route mid-retry (N13) and an Unavailable tab whose attempt
 * has not settled yet (N14 with Stop retrying still offered).
 */
export function liveRetryFor(row: RecoveryTabSnapshot | null): ProviderRecoveryRef | null {
  return row?.retry ?? null;
}

/** Short protocol tag for the provider chip: `SFTP` / `SMB`. */
export function remoteProtocolLabel(remote: RemoteRouteIdentity): string {
  if (remote.protocol === "transfer") {
    const mode = remote.transport;
    if (typeof mode === "string") return mode === "ftp" ? "FTP (unencrypted)" : "FTPS";
    return mode.web_dav.unencrypted ? "WebDAV (unencrypted)" : "WebDAV";
  }
  return remote.protocol === "sftp" ? "SFTP" : "SMB";
}

/** The host an Unavailable title names, when the endpoint identity is known. */
export function remoteHost(remote: RemoteRouteIdentity | null | undefined): string | null {
  return remote?.host ?? null;
}

/**
 * Core-owned-style fallback endpoint label when no saved connection supplies
 * a nickname — the same `user@host` shape PaneChrome falls back to for an
 * unsaved SFTP mount, and `host · share` for SMB.
 */
export function remoteEndpointLabel(remote: RemoteRouteIdentity): string {
  return remote.protocol !== "smb"
    ? `${remote.username}@${remote.host}`
    : `${remote.host} · ${remote.share}`;
}

/** Mirror of `connections.ts`'s private root normalizer (default `/`). */
function normalizeRemoteRoot(root: string | null | undefined): string {
  if (root == null || root === "" || root === "/") return "/";
  const trimmed = root.startsWith("/") ? root : `/${root}`;
  return trimmed.length > 1 && trimmed.endsWith("/") ? trimmed.slice(0, -1) : trimmed;
}

/**
 * The saved record for exactly this endpoint, or null. Exact field equality
 * only — a near-match endpoint is a different connection, and guessing one
 * would reconnect the wrong account (design decision 1: never a guessed
 * endpoint mapping).
 */
export function connectionForRemote(
  remote: RemoteRouteIdentity | null | undefined,
  connections: readonly ConnectionInfo[],
): ConnectionInfo | null {
  if (remote == null) return null;
  if (remote.protocol !== "smb") {
    const mode = remote.protocol === "transfer" ? remote.transport : "sftp";
    return connections.find((entry) =>
      (typeof mode === "string"
        ? (mode === "implicit_ftps" ? entry.kind === "ftps" && entry.tls_mode === "implicit"
          : entry.kind === mode && entry.tls_mode !== "implicit")
        : entry.kind === "webdav" && !!entry.unencrypted === mode.web_dav.unencrypted && !!entry.bearer === mode.web_dav.bearer) &&
      entry.host === remote.host &&
      entry.port === remote.port &&
      entry.username === remote.username &&
      normalizeRemoteRoot(entry.remote_root) === normalizeRemoteRoot(remote.root)
    ) ?? null;
  }
  return connections.find((entry) =>
    entry.kind === "smb" &&
    entry.host === remote.host &&
    (entry.share ?? "") === remote.share
  ) ?? null;
}

/**
 * What the pane's Retry action can honestly do. SFTP reconnects through the
 * existing `connections.connect { nickname }` command (the same one Saved
 * connections uses) once the exact saved record is found; SMB remounts
 * explicitly through `locations.open_smb_assist` — never an SFTP-style
 * automatic retry, and never a resume promise. Without a matching saved
 * record there is no credential to retry with, so the only truthful action
 * is the connection details surface.
 */
export type RecoveryRetryPlan =
  | { kind: "connect"; nickname: string }
  | { kind: "smb-remount"; host: string; share: string }
  | { kind: "details" };

export function planRecoveryRetry(
  remote: RemoteRouteIdentity | null | undefined,
  connections: readonly ConnectionInfo[],
): RecoveryRetryPlan {
  if (remote == null) return { kind: "details" };
  if (remote.protocol === "smb") {
    return { kind: "smb-remount", host: remote.host, share: remote.share };
  }
  const match = connectionForRemote(remote, connections);
  return match == null ? { kind: "details" } : { kind: "connect", nickname: match.nickname };
}

/** The actions an Unavailable pane offers; `stop` joins whenever a retry ref is live. */
export type UnavailableActionId = "retry" | "details" | "home";

export interface UnavailableAction {
  id: UnavailableActionId;
  label: string;
  primary: boolean;
}

export interface UnavailablePresentation {
  title: string;
  detail: string;
  /**
   * `error` reads as a failure (danger accent); `info` reads as an
   * invitation — a deliberate disconnect or a missing credential is a
   * normal state, not a fault (desktop-connections spec: "A missing
   * credential is not an error").
   */
  tone: "error" | "info";
  actions: UnavailableAction[];
}

const HOME_ACTION: UnavailableAction = { id: "home", label: "Go to Home", primary: false };
const DETAILS_ACTION: UnavailableAction = { id: "details", label: "Connection details", primary: false };

/**
 * The cause → (title, detail, actions) mapping, one arm per wire variant.
 * Reconnect-style Retry is offered only where reconnecting can actually
 * help: a missing/denied folder is a folder problem, not a transport one,
 * so retrying authentication there is exactly the blind retry-everything
 * the remote-recovery spec forbids.
 */
export function unavailablePresentation(
  cause: UnavailableCause,
  host: string | null,
): UnavailablePresentation {
  switch (cause) {
    case "deliberate_disconnect":
      return {
        title: "Disconnected",
        detail: "You disconnected this location. It stays disconnected until you connect it again.",
        tone: "info",
        actions: [{ id: "retry", label: "Connect", primary: true }, DETAILS_ACTION, HOME_ACTION],
      };
    case "missing_credentials":
      return {
        title: "Sign in required",
        detail: "Quickthorn has no saved credential for this account. Sign in to connect.",
        tone: "info",
        actions: [{ id: "retry", label: "Sign in", primary: true }, DETAILS_ACTION, HOME_ACTION],
      };
    case "rejected_trust":
      return {
        title: "Server key not trusted",
        detail: host == null
          ? "The server's host key was rejected or changed. Review the connection before connecting again."
          : `The host key for ${host} was rejected or changed. Review the connection before connecting again.`,
        tone: "error",
        actions: [{ ...DETAILS_ACTION, primary: true }, HOME_ACTION],
      };
    case "unreachable_host":
      return {
        title: host == null ? "Cannot reach this location" : `Cannot reach ${host}`,
        detail: "The reconnect attempts have stopped. Your tab and path are kept.",
        tone: "error",
        actions: [{ id: "retry", label: "Retry", primary: true }, DETAILS_ACTION, HOME_ACTION],
      };
    case "missing_folder":
      return {
        title: "Folder not found",
        detail: "This folder no longer exists on the server. Your tab and path are kept — the folders above it may still be valid.",
        tone: "error",
        actions: [{ ...HOME_ACTION, primary: true }, DETAILS_ACTION],
      };
    case "access_denied":
      return {
        title: "Access denied",
        detail: "The server refused access to this folder. Your tab and path are kept.",
        tone: "error",
        actions: [{ ...DETAILS_ACTION, primary: true }, HOME_ACTION],
      };
    case "unresolved_endpoint":
      return {
        title: "Location unavailable",
        detail: "Quickthorn kept this remote tab but could not match it to a known endpoint.",
        tone: "error",
        actions: [{ ...DETAILS_ACTION, primary: true }, HOME_ACTION],
      };
    case "transport_other":
      return {
        title: "Connection interrupted",
        detail: "The reconnect attempts have stopped. Your tab and path are kept.",
        tone: "error",
        actions: [{ id: "retry", label: "Retry", primary: true }, DETAILS_ACTION, HOME_ACTION],
      };
  }
}

/**
 * The stale-context line. `has_cached_context: true` means core holds the
 * last loaded listing window — but no row crosses the wire, so the label is
 * all the pane can honestly show (no dimmed listing, no invented rows).
 */
export function staleContextCopy(hasCachedContext: boolean): string {
  return hasCachedContext
    ? "Last loaded listing kept · Not current"
    : "No listing was cached before this tab became unavailable.";
}

export interface UnavailableCrumb {
  label: string;
  /** Navigation target for a breadcrumb button; null renders retained text only. */
  target: string | null;
}

/**
 * Rebuild the retained breadcrumb trail from the route itself. With an
 * endpoint identity the first crumb is the provider chip (saved nickname
 * when one matches, else the `user@host` / `host · share` fallback) and the
 * rest are the retained relative-path segments, each targeting its own
 * cumulative logical path so a missing/denied folder's parent stays one
 * click away. Without an identity the raw path is shown as static text —
 * there is no trustworthy segmentation to invent.
 */
export function unavailableBreadcrumbs(
  route: UnavailableRoute,
  nickname: string | null,
): UnavailableCrumb[] {
  const remote = route.remote ?? null;
  if (remote == null) {
    return [{ label: route.path, target: null }];
  }
  const relativeSegments = remote.relative_path.split("/").filter(Boolean);
  const pathSegments = route.path.split("/").filter(Boolean);
  const rootDepth = pathSegments.length - relativeSegments.length;
  if (rootDepth < 0) {
    // Identity and path disagree; show what is known rather than a computed wrong trail.
    return [{ label: route.path, target: null }];
  }
  const rootTarget = `/${pathSegments.slice(0, rootDepth).join("/")}`;
  const chip: UnavailableCrumb = {
    label: `${nickname ?? remoteEndpointLabel(remote)} · ${remoteProtocolLabel(remote)}`,
    target: rootTarget,
  };
  const crumbs: UnavailableCrumb[] = [chip];
  relativeSegments.forEach((segment, index) => {
    crumbs.push({
      label: segment,
      target: `${rootTarget === "/" ? "" : rootTarget}/${relativeSegments.slice(0, index + 1).join("/")}`,
    });
  });
  return crumbs;
}

export interface RetryBannerCopy {
  /** The one-line stage text, e.g. "Connection interrupted · Reconnecting…". */
  stage: string;
  /** The next-retry hint when the provider publishes a delay, else null. */
  hint: string | null;
}

/** N13 banner copy from the provider's own retry observation — never a UI timer. */
export function retryBannerCopy(retry: ProviderRecoveryRef): RetryBannerCopy {
  return {
    stage: retry.stage === "reconnecting"
      ? "Connection interrupted · Reconnecting…"
      : "Connection interrupted · Waiting to retry…",
    hint: retry.next_retry_in_ms != null
      ? `Next retry in ${Math.max(1, Math.ceil(retry.next_retry_in_ms / 1000))} s`
      : null,
  };
}

/**
 * The honest outcome of Stop retrying, including the shared scope core
 * snapshotted before acting — this is never presented as a harmless
 * view-only action (queue-ui spec: "Stop retrying SHALL disclose its
 * shared-job scope").
 */
export function recoveryStopCopy(result: RecoveryStopResult): string {
  switch (result.outcome) {
    case "stopped": {
      const jobs = result.affected_jobs.total;
      const tabs = result.affected_tabs.total;
      const parts = ["Retrying stopped."];
      if (jobs > 0) {
        parts.push(jobs === 1 ? "1 job was waiting on it." : `${jobs} jobs were waiting on it.`);
      }
      if (tabs > 0) {
        parts.push(
          tabs === 1
            ? "1 other tab shares this connection and stays unavailable."
            : `${tabs} other tabs share this connection and stay unavailable.`,
        );
      }
      return parts.join(" ");
    }
    case "already_reconnected":
      return "Already reconnected — nothing was stopped.";
    case "already_exhausted":
      return "This retry had already stopped on its own.";
    case "already_stopped":
      return "This retry was already stopped.";
    case "unknown_or_stale":
      return "This retry is no longer known — the pane already shows the latest state.";
  }
}

export interface StopOutcomeLine {
  attempt: number;
  text: string;
}

/**
 * Whether a stored Stop outcome still describes this tab's row. It is
 * cleared by the two states that would make it a lie: the row is gone
 * (the tab reconnected or left the recovery set), or a NEWER attempt is
 * now running for the same tab.
 */
export function visibleStopOutcome(
  stored: StopOutcomeLine | null,
  row: RecoveryTabSnapshot | null,
): string | null {
  if (stored == null || row == null) return null;
  const retry = row.retry ?? null;
  if (retry != null && retry.attempt_id !== stored.attempt) return null;
  return stored.text;
}

/** The safe local root destination of Go to Home — the System location's id. */
export function homeLocationId(locations: readonly LocationInfo[]): string | null {
  return locations.find((location) => location.kind === "System")?.id ?? null;
}
