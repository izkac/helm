/**
 * Listening to core's invalidation events.
 *
 * An event says *which tab or job is stale*, never what changed. The UI
 * responds by re-querying that address — the only correct response, because a
 * missed event must be recoverable and therefore no event may be the sole
 * carrier of anything (ADR-0004, ADR-0010).
 *
 * That property is what makes the shell's polling pump acceptable: it
 * coalesces bursts, so events *are* dropped, and dropping them costs nothing
 * but latency.
 */
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

import type { Event as CoreEvent, FolderTreeView, PaneSide } from "./generated/api";

/** Must match `EVENT_CHANNEL` in `src/events.rs`. */
const CHANNEL = "quickthorn://listing";

/** Singleton favorites-cache invalidation; data is recovered through typed queries. */
export function onFavoritesInvalidated(onInvalidated: () => void): Promise<UnlistenFn> {
  return listen("quickthorn://favorites", onInvalidated);
}

/** Pane-addressed invalidation only; mounted pickers recover through their captured query. */
export function onProjectPlacesChanged(onInvalidated: (pane: PaneSide) => void): Promise<UnlistenFn> {
  return listen<CoreEvent>(CHANNEL, message => {
    if ("ProjectPlacesChanged" in message.payload) onInvalidated(message.payload.ProjectPlacesChanged.pane);
  });
}

/**
 * The tab an event concerns, or `null` when it concerns no tab at all.
 *
 * The wire gained a third variant — `JobUpdated`, from the operation queue —
 * and this narrowing stopped compiling the moment it did. That is the drift
 * trap working as designed (ADR-0018): the frontend cannot quietly go on
 * believing in a two-variant union.
 *
 * A job event is *not* a listing event and must not be answered by refetching
 * a tab. It returns `null`; job invalidation goes through {@link affectedJob}
 * / {@link onJobUpdated} instead.
 */
export function onComparisonChanged(
  callback: (kind: "diff" | "sync", session: number) => void,
): Promise<UnlistenFn> {
  return listen<CoreEvent>(CHANNEL, ({ payload }) => {
    if ("DiffChanged" in payload) callback("diff", payload.DiffChanged.session);
    if ("SyncChanged" in payload) callback("sync", payload.SyncChanged.session);
  });
}

export function onCmdlineRunUpdated(callback: (run: number, generation: number) => void): Promise<UnlistenFn> {
  return listen<CoreEvent>(CHANNEL, ({ payload }) => {
    if ("CmdlineRunUpdated" in payload) callback(payload.CmdlineRunUpdated.run, payload.CmdlineRunUpdated.generation);
  });
}

export function affectedTab(event: CoreEvent): number | null {
  if ("GitMarkersChanged" in event) return event.GitMarkersChanged.tab;
  if ("EnrichmentChanged" in event) return event.EnrichmentChanged.tab;
  if ("ListingUpdated" in event) return event.ListingUpdated.tab;
  if ("ListingInvalidated" in event) return event.ListingInvalidated.tab;
  return null;
}

/** True when the event is a job-queue invalidation. */
export function isJobUpdated(event: CoreEvent): boolean {
  return "JobUpdated" in event;
}

/**
 * The job an event concerns, or `null` when it is not a job event.
 *
 * Parallel to {@link affectedTab}: listing events name no job.
 */
export function affectedJob(event: CoreEvent): number | null {
  if ("JobUpdated" in event) return event.JobUpdated.job;
  return null;
}

/** The cached Locations snapshot generation, or `null` for other events. */
export function affectedLocationsGeneration(event: CoreEvent): number | null {
  if ("LocationsChanged" in event) return event.LocationsChanged.generation;
  return null;
}

/** The shared recovery generation, or `null` for other events. */
export function affectedRecoveryGeneration(event: CoreEvent): number | null {
  if ("RecoveryChanged" in event) return event.RecoveryChanged.generation;
  return null;
}

/** The space-usage scan generation, or `null` for other events. */
export function affectedSpaceUsageGeneration(event: CoreEvent): number | null {
  if ("SpaceUsageChanged" in event) return event.SpaceUsageChanged.generation;
  return null;
}

/** The find session an event concerns, or `null` for other events. */
export function affectedFindSession(event: CoreEvent): { session: number; generation: number } | null {
  if ("FindUpdated" in event) return event.FindUpdated;
  return null;
}

export interface CoreEventHandlers {
  onListing: (tab: number) => void;
  onJob: (job: number) => void;
  onLocations: (generation: number) => void;
  /** Recovery invalidation; optional until a shell surface consumes it. */
  onRecovery?: (generation: number) => void;
  /** Space-usage invalidation; carries only a generation address. */
  onSpaceUsage?: (generation: number) => void;
  onCmdlineRun?: (run: number, generation: number) => void;
  onFolderTree?: (view: FolderTreeView, generation: number) => void;
  onTrash?: (pane: PaneSide, tab: number, generation: number) => void;
  onEditSessions?: (generation: number) => void;
  onFind?: (session: number, generation: number) => void;
}

/**
 * Route a core invalidation to its matching handler.
 *
 * `JobUpdated` must not refresh listings solely because a job moved.
 */
export function routeCoreEvent(event: CoreEvent, handlers: CoreEventHandlers): void {
  if ("ListingUpdated" in event) {
    handlers.onListing(event.ListingUpdated.tab);
    return;
  }
  if ("ListingInvalidated" in event) {
    handlers.onListing(event.ListingInvalidated.tab);
    return;
  }
  if ("JobUpdated" in event) {
    handlers.onJob(event.JobUpdated.job);
    return;
  }
  if ("LocationsChanged" in event) {
    handlers.onLocations(event.LocationsChanged.generation);
    return;
  }
  if ("ConnectionAttemptsChanged" in event) {
    // The attempt registry changed; the event carries an address, never data.
    // The mounted editor re-reads `Query::ConnectionAttempt` on its own short
    // poll while a connect is in flight, so nothing in this shell consumes the
    // invalidation directly — but the variant must stay handled, or a future
    // event would slip past the exhaustiveness check below.
    return;
  }
  if ("RecoveryChanged" in event) {
    // Task 5.1/5.2 (workspace-network-recovery): an Unavailable tab appeared,
    // was reclassified or reopened live, a retry attempt was stopped, or the
    // startup restore report gained a settled entry. Carries only a
    // generation, never data — consumers recover via `Query::RecoverySnapshot`
    // / `Query::RestoreSnapshot`, so a missed event costs latency only.
    handlers.onRecovery?.(event.RecoveryChanged.generation);
    return;
  }
  if ("ProjectPlacesChanged" in event) {
    // Mounted pickers subscribe through onProjectPlacesChanged; the shell's
    // listing views have no project observation to refresh here.
    return;
  }
  if ("DiffChanged" in event || "SyncChanged" in event) return;
  if ("GitMarkersChanged" in event) {
    handlers.onListing(event.GitMarkersChanged.tab);
    return;
  }
  if ("EnrichmentChanged" in event) {
    handlers.onListing(event.EnrichmentChanged.tab);
    return;
  }
  if ("SpaceUsageChanged" in event) {
    handlers.onSpaceUsage?.(event.SpaceUsageChanged.generation);
    return;
  }
  if ("CmdlineRunUpdated" in event) {
    const { run, generation } = event.CmdlineRunUpdated;
    handlers.onCmdlineRun?.(run, generation);
    return;
  }
  if ("FolderTreeChanged" in event) {
    const { view, generation } = event.FolderTreeChanged;
    handlers.onFolderTree?.(view, generation);
    return;
  }
  if ("FileColorsChanged" in event) return;
  if ("TrashUpdated" in event) {
    const { pane, tab, generation } = event.TrashUpdated;
    handlers.onTrash?.(pane, tab, generation);
    return;
  }
  if ("EditSessionsChanged" in event) {
    handlers.onEditSessions?.(event.EditSessionsChanged.generation);
    return;
  }
  if ("FindUpdated" in event) {
    handlers.onFind?.(event.FindUpdated.session, event.FindUpdated.generation);
    return;
  }
  event satisfies never;
}

/**
 * Call `onInvalidated` whenever a find session lands hits or settles.
 * Carries only `(session, generation)` — never hit data.
 */
export async function onFindUpdated(
  onInvalidated: (session: number, generation: number) => void,
): Promise<UnlistenFn> {
  return listen<CoreEvent>(CHANNEL, (message) => {
    const update = affectedFindSession(message.payload);
    if (update !== null) onInvalidated(update.session, update.generation);
  });
}

/** Re-query `EditSessions`; the event carries only an invalidation generation. */
export function onEditSessionsChanged(callback: (generation: number) => void): Promise<UnlistenFn> {
  const ignore = () => undefined;
  return listen<CoreEvent>(CHANNEL, ({ payload }) => {
    routeCoreEvent(payload, { onListing: ignore, onJob: ignore, onLocations: ignore, onEditSessions: callback });
  });
}

/** Trash invalidation carries only `(pane, tab, generation)`; UI re-queries `TrashWindow`. */
export function onTrashUpdated(
  callback: (pane: PaneSide, tab: number, generation: number) => void,
): Promise<UnlistenFn> {
  const ignore = () => undefined;
  return listen<CoreEvent>(CHANNEL, ({ payload }) => {
    routeCoreEvent(payload, { onListing: ignore, onJob: ignore, onLocations: ignore, onTrash: callback });
  });
}

/** File colours are global. Re-query the visible listing windows on change. */
export function onFileColorsChanged(callback: () => void): Promise<UnlistenFn> {
  return listen<CoreEvent>(CHANNEL, ({ payload }) => {
    if ("FileColorsChanged" in payload) callback();
  });
}

export function onFolderTreeChanged(callback: NonNullable<CoreEventHandlers["onFolderTree"]>): Promise<UnlistenFn> {
  const ignore = () => undefined;
  return listen<CoreEvent>(CHANNEL, ({ payload }) => {
    routeCoreEvent(payload, { onListing: ignore, onJob: ignore, onLocations: ignore, onFolderTree: callback });
  });
}

/**
 * Report the affected tab for listing, Git marker and enrichment (column-set
 * cells, thumbnails) invalidations. Callers can give the decoration kinds
 * their own handlers when only the window needs a refresh.
 *
 * Deliberately hands over only the tab id: a caller that received the whole
 * event might start reading `total` from it and rendering that, which is
 * state carried by the event stream — recoverable in principle, but now
 * *sourced* from a channel that drops. The tab id is an address, not data.
 */
export async function onListingInvalidated(
  onInvalidated: (tab: number) => void,
  onGitInvalidated: (tab: number) => void = onInvalidated,
  onEnrichmentInvalidated: (tab: number) => void = onGitInvalidated,
): Promise<UnlistenFn> {
  return listen<CoreEvent>(CHANNEL, (message) => {
    const tab = affectedTab(message.payload);
    if (tab === null) return;
    if ("GitMarkersChanged" in message.payload) onGitInvalidated(tab);
    else if ("EnrichmentChanged" in message.payload) onEnrichmentInvalidated(tab);
    else onInvalidated(tab);
  });
}

/**
 * Call `onInvalidated` with the job id of every `JobUpdated` that arrives.
 *
 * Only the job id crosses — never generation, progress, or undo state. Jobs
 * and global undo status are re-queried by the queue store so a missed event
 * remains recoverable.
 */
export async function onJobUpdated(
  onInvalidated: (job: number) => void,
): Promise<UnlistenFn> {
  return listen<CoreEvent>(CHANNEL, (message) => {
    const job = affectedJob(message.payload);
    if (job !== null) onInvalidated(job);
  });
}

/**
 * Call `onInvalidated` with the generation address of every locations change.
 * Candidates and errors remain recoverable through `DiscoveredLocations`.
 */
export async function onLocationsChanged(
  onInvalidated: (generation: number) => void,
): Promise<UnlistenFn> {
  return listen<CoreEvent>(CHANNEL, (message) => {
    const generation = affectedLocationsGeneration(message.payload);
    if (generation !== null) onInvalidated(generation);
  });
}

/**
 * Call `onInvalidated` with the generation address of every recovery change.
 * Same invalidation-only contract as {@link onLocationsChanged}: the recovery
 * and restore snapshots are re-queried, so a missed event stays recoverable.
 */
export async function onRecoveryChanged(
  onInvalidated: (generation: number) => void,
): Promise<UnlistenFn> {
  return listen<CoreEvent>(CHANNEL, (message) => {
    const generation = affectedRecoveryGeneration(message.payload);
    if (generation !== null) onInvalidated(generation);
  });
}

/**
 * Call `onInvalidated` with the generation address of every space-usage change.
 * Visible panes re-query their bounded `ListWindow`; a missed event only costs
 * latency.
 */
export async function onSpaceUsageChanged(
  onInvalidated: (generation: number) => void,
): Promise<UnlistenFn> {
  return listen<CoreEvent>(CHANNEL, (message) => {
    const generation = affectedSpaceUsageGeneration(message.payload);
    if (generation !== null) onInvalidated(generation);
  });
}
