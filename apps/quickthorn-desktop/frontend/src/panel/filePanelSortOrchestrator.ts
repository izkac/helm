import type { AddressedOutcome, CoreCommandGateway } from "../coreCommandGateway";
import type { PaneViewMode, PaneChromeSnapshot, PaneSide, SortKey, WindowResult, WorkspaceSnapshot } from "../generated/api";
import { cancelPaneListing, fetchPaneChrome, fetchPanelProjection, fetchPanelWindow, historyBackPane, matchingPanelSource, navigatePaneBreadcrumb, refreshPane, sortPaneByHeader, type CoreQuery, type PaneChromeActionIntent } from "./paneChromeController";
import { viewLength } from "./parentEntry";
import type { WindowRequest } from "./window";

export interface PanelProjection {
  tab: number;
  chrome: PaneChromeSnapshot;
  window: WindowResult;
}

interface FilePanelSortOrchestratorOptions {
  queryCore: CoreQuery;
  commandGateway: CoreCommandGateway;
  pane: () => PaneSide;
  tab: () => number;
  refreshWorkspace: () => Promise<WorkspaceSnapshot>;
  chrome?: () => PaneChromeSnapshot | null;
  window?: () => WindowResult | null;
  publish: (projection: PanelProjection, request: WindowRequest, chromeFresh: boolean) => void;
  /** Called after an addressed pane-chrome mutation publishes so the shell can sync Workspace snapshot state. */
  onAddressedPublished?: () => void;
  publishChrome?: (tab: number, chrome: PaneChromeSnapshot) => boolean;
  /** Resolve the full viewport window once a zero-row initial-reading probe finishes. */
  resolveFullWindow?: (total: number) => WindowRequest;
  fail: (message: string) => void;
  recordRoundtrip?: (milliseconds: number) => void;
  now?: () => number;
}

/** Sequenced production orchestrator for listing and pane-chrome work. */
export function createFilePanelSortOrchestrator(options: FilePanelSortOrchestratorOptions) {
  let alive = true;
  let sequence = 0;
  let windowSequence = 0;
  let capacitySequence = 0;
  let settledSequence = 0;
  let publishedSequence = 0;
  let transitionInFlight = false;
  /** A window refresh that gave way to a full projection; asked again once that settles. */
  let missed: { window: WindowResult; repeat: () => void } | null = null;
  let pendingTransitionReconcile: (() => void) | null = null;
  let capacityRefreshRunning = false;
  const capacityWaiters: Array<{ revision: number; settle: () => void }> = [];
  const now = options.now ?? (() => performance.now());
  const current = (seq: number, tab: number) => alive && seq === sequence && tab === options.tab();
  const latestCapacityRevision = () => capacityWaiters.at(-1)?.revision ?? 0;
  const settleCapacityThrough = (revision: number) => {
    const settled = capacityWaiters.filter((waiter) => waiter.revision <= revision);
    const pending = capacityWaiters.filter((waiter) => waiter.revision > revision);
    capacityWaiters.splice(0, capacityWaiters.length, ...pending);
    for (const waiter of settled) waiter.settle();
  };
  const fullProjectionIsPublished = () => settledSequence === sequence && publishedSequence === sequence;
  const runCapacityRefresh = async (revision: number): Promise<void> => {
    const fullSequence = sequence;
    const tab = options.tab();
    const started = now();
    try {
      const result = await fetchPaneChrome(options.queryCore, tab);
      options.recordRoundtrip?.(now() - started);
      if (!alive || tab !== options.tab() || result.tab !== options.tab()) {
        settleCapacityThrough(revision);
      } else if (fullSequence !== sequence || !fullProjectionIsPublished()) {
        // A newer full projection owns the panel. Keep this request queued so
        // its capacity is reread only after that projection publishes.
        return;
      } else {
        // A newer capacity revision supersedes this result. Its queued query
        // will publish the newer cache snapshot instead.
        if (revision === latestCapacityRevision()) {
          const window = options.window?.();
          if (!window || matchingPanelSource(result.chrome, window)) options.publishChrome?.(tab, result.chrome);
        }
        settleCapacityThrough(revision);
      }
    } catch {
      // Capacity is optional pane chrome. A failed attempt settles its callers
      // without changing any listing or chrome state.
      settleCapacityThrough(revision);
    }
  };
  const startCapacityRefresh = () => {
    if (
      !alive
      || capacityRefreshRunning
      || capacityWaiters.length === 0
      || options.publishChrome == null
      || !fullProjectionIsPublished()
    ) return;
    const revision = latestCapacityRevision();
    capacityRefreshRunning = true;
    void runCapacityRefresh(revision).finally(() => {
      capacityRefreshRunning = false;
      startCapacityRefresh();
    });
  };
  /** Marks a full projection as over, however it ended, and repeats what gave way to it. */
  const settle = (seq: number) => {
    if (!alive || seq !== sequence) return;
    settledSequence = seq;
    const gaveWay = missed;
    missed = null;
    const shown = options.window?.();
    if (!gaveWay || (shown?.source_id === gaveWay.window.source_id && (shown?.generation ?? 0) >= gaveWay.window.generation)) return;
    gaveWay.repeat();
  };
  const fail = (seq: number, tab: number, error: unknown) => {
    if (current(seq, tab)) {
      settledSequence = seq;
      settleCapacityThrough(capacitySequence);
      options.fail(error instanceof Error ? error.message : String(error));
    }
  };
  const failWindow = (seq: number, tab: number, error: unknown) => {
    if (seq === windowSequence && tab === options.tab()) {
      options.fail(error instanceof Error ? error.message : String(error));
    }
  };
  const publish = (
    seq: number,
    tab: number,
    request: WindowRequest,
    projection: PanelProjection,
    chromeFresh = true,
  ): boolean => {
    if (!current(seq, tab) || projection.tab !== options.tab()) return false;
    settledSequence = seq;
    if (chromeFresh) windowSequence += 1;
    options.publish(projection, request, chromeFresh);
    if (!chromeFresh) return true;
    publishedSequence = seq;
    startCapacityRefresh();
    return true;
  };

  return {
    dispose(): void { alive = false; sequence += 1; windowSequence += 1; pendingTransitionReconcile = null; missed = null; settleCapacityThrough(capacitySequence); },
    /** True when the latest sequenced full projection has already settled. */
    isSettled(): boolean { return settledSequence === sequence; },
    /**
     * When a source-transition full projection is already in flight, defer a
     * concurrent chromeIdentity reconciliation until it settles instead of
     * cancelling and duplicating the in-flight PaneChrome + ListWindow pair.
     */
    deferIfTransitionInFlight(reconcile: () => void): boolean {
      if (!transitionInFlight) return false;
      pendingTransitionReconcile = reconcile;
      return true;
    },
    /** Initial/tab load: one chrome/window pair. */
    async initial(request: WindowRequest): Promise<void> {
      pendingTransitionReconcile = null;
      const seq = ++sequence;
      const tab = options.tab();
      const started = now();
      try {
        const projection = await fetchPanelProjection(options.queryCore, tab, request);
        options.recordRoundtrip?.(now() - started);
        publish(seq, tab, request, projection);
      } catch (error) { fail(seq, tab, error); } finally { settle(seq); }
    },

    /** Chrome-changing refresh (navigation, sorting). */
    async fetch(request: WindowRequest): Promise<void> {
      pendingTransitionReconcile = null;
      const seq = ++sequence;
      const tab = options.tab();
      const started = now();
      try {
        const projection = await fetchPanelProjection(options.queryCore, tab, request);
        options.recordRoundtrip?.(now() - started);
        publish(seq, tab, request, projection);
      } catch (error) { fail(seq, tab, error); } finally { settle(seq); }
    },

    /** Scroll/total-stream refresh: exactly one ListWindow query. */
    async fetchWindow(request: WindowRequest): Promise<void> {
      const seq = ++windowSequence;
      const tab = options.tab();
      const started = now();
      try {
        let result = await fetchPanelWindow(options.queryCore, tab, request);
        let held = request;
        // During initial folder reading the panel sends a zero-row probe (`len: 0`)
        // so core can report `initial_read_count` without sorting or decorating
        // rows the panel hides. As soon as that probe observes completion, fetch
        // the real viewport window before publishing so rows land in one paint.
        if (
          held.len === 0
          && result.window.initial_read_count == null
          && seq === windowSequence
          && options.resolveFullWindow != null
        ) {
          const total = viewLength(result.window, 0);
          if (total > 0) {
            held = options.resolveFullWindow(total);
            result = await fetchPanelWindow(options.queryCore, tab, held);
          }
        }
        // A listing that shrank under the view (a delete in this folder)
        // answers a window that starts past its new last page. Publishing it
        // left the pane blank until the clamped scroll position fetched
        // again, so ask for the last full page first. Bounded: the listing
        // can keep shrinking between asks.
        for (let retry = 0; retry < 2; retry += 1) {
          // The view counts the `..` row; the content total does not.
          const lastPage = Math.max(0, viewLength(result.window, 0) - held.len);
          if (held.offset <= lastPage || seq !== windowSequence) break;
          held = { offset: lastPage, len: held.len };
          result = await fetchPanelWindow(options.queryCore, tab, held);
        }
        options.recordRoundtrip?.(now() - started);
        const chrome = options.chrome?.();
        if (seq === windowSequence && tab === options.tab() && result.tab === options.tab() && chrome != null) {
          if (!matchingPanelSource(chrome, result.window)) {
            // A full chrome+window projection is already in flight (for example
            // from chromeIdentity changing in the same Workspace update): let
            // it land instead of racing a second PaneChrome + ListWindow. It
            // may have read an older state than this answer: `settle` checks.
            if (settledSequence !== sequence) {
              const again = options.resolveFullWindow ? { offset: 0, len: 0 } : request;
              missed = { window: result.window, repeat: () => void this.fetchWindow(again) };
              return;
            }
            const fullSequence = ++sequence;
            const transitionRequest =
              result.window.initial_read_count != null
                ? { offset: 0, len: 0 }
                : options.resolveFullWindow?.(viewLength(result.window, 0)) ?? held;
            transitionInFlight = true;
            try {
              const projection = await fetchPanelProjection(options.queryCore, tab, transitionRequest);
              // A source transition owns chrome and rows together. Ordinary
              // same-source streaming still uses the single-window path.
              publish(fullSequence, tab, transitionRequest, projection);
            } finally {
              transitionInFlight = false;
              settle(fullSequence);
              const reconcile = pendingTransitionReconcile;
              pendingTransitionReconcile = null;
              reconcile?.();
            }
            return;
          }
          options.publish({ tab: result.tab, chrome, window: result.window }, held, false);
        }
      } catch (error) { failWindow(seq, tab, error); }
    },

    async activate(key: SortKey, request: WindowRequest): Promise<void> {
      const seq = ++sequence;
      const tab = options.tab();
      try {
        await sortPaneByHeader(options.commandGateway, {
          pane: options.pane(), tab, refreshWorkspace: options.refreshWorkspace,
          refetch: () => fetchPanelProjection(options.queryCore, tab, request),
          publish: (projection) => {
            if (publish(seq, tab, request, projection)) options.onAddressedPublished?.();
          },
        }, key);
      } catch (error) { fail(seq, tab, error); } finally { settle(seq); }
    },

    async chooseLayout(mode: PaneViewMode | "fold", request: WindowRequest, args?: Record<string, string | boolean>): Promise<void> {
      const seq = ++sequence;
      const tab = options.tab();
      try {
        const outcome = await options.commandGateway.addressed({
          pane: options.pane(), tab, refreshWorkspace: options.refreshWorkspace,
          mutation: { Execute: { id: `view.${mode}`, ...(args && { args }) } },
          refetch: () => fetchPanelProjection(options.queryCore, tab, request),
          publish: projection => publish(seq, tab, request, projection),
        });
        if (outcome === "published") options.onAddressedPublished?.();
      } catch (error) { fail(seq, tab, error); } finally { settle(seq); }
    },

    async filter(pattern: string, request: WindowRequest): Promise<AddressedOutcome | "failed"> {
      const seq = ++sequence;
      const tab = options.tab();
      const filterRequest = { offset: 0, len: request.len };
      try {
        return await options.commandGateway.addressed({
          pane: options.pane(),
          tab,
          mutation: { SetFilter: { pattern } },
          refreshWorkspace: options.refreshWorkspace,
          refetch: () => fetchPanelProjection(options.queryCore, tab, filterRequest),
          publish: (projection) => publish(seq, tab, filterRequest, projection),
        }).then((outcome) => {
          if (outcome === "published") options.onAddressedPublished?.();
          return outcome;
        });
      } catch (error) {
        fail(seq, tab, error);
        return "failed";
      } finally { settle(seq); }
    },

    async navigate(target: string, request: WindowRequest): Promise<void> {
      const seq = ++sequence;
      const tab = options.tab();
      try {
        const outcome = await navigatePaneBreadcrumb(options.commandGateway, {
          pane: options.pane(), tab, refreshWorkspace: options.refreshWorkspace,
          refetch: () => fetchPanelProjection(options.queryCore, tab, request),
          publish: (projection) => publish(seq, tab, request, projection),
        }, target);
        if (outcome === "published") options.onAddressedPublished?.();
      } catch (error) { fail(seq, tab, error); } finally { settle(seq); }
    },

    async refresh(request: WindowRequest): Promise<AddressedOutcome | "failed"> {
      const seq = ++sequence;
      const tab = options.tab();
      try {
        const outcome = await refreshPane(options.commandGateway, {
          pane: options.pane(), tab, refreshWorkspace: options.refreshWorkspace,
          refetch: () => fetchPanelProjection(options.queryCore, tab, request),
          publish: (projection) => publish(seq, tab, request, projection),
        });
        if (outcome === "published") options.onAddressedPublished?.();
        return outcome;
      } catch (error) {
        fail(seq, tab, error);
        return "failed";
      } finally { settle(seq); }
    },

    async historyBack(request: WindowRequest): Promise<AddressedOutcome | "failed"> {
      const seq = ++sequence;
      const tab = options.tab();
      try {
        const outcome = await historyBackPane(options.commandGateway, {
          pane: options.pane(), tab, refreshWorkspace: options.refreshWorkspace,
          refetch: () => fetchPanelProjection(options.queryCore, tab, request),
          publish: (projection) => publish(seq, tab, request, projection),
        });
        if (outcome === "published") options.onAddressedPublished?.();
        return outcome;
      } catch (error) {
        fail(seq, tab, error);
        return "failed";
      } finally { settle(seq); }
    },

    /** Stop the pane's active tab's in-flight enumeration, then publish whatever it lands on (Cancelled). */
    async cancel(request: WindowRequest): Promise<AddressedOutcome | "failed"> {
      const seq = ++sequence;
      const tab = options.tab();
      try {
        const outcome = await cancelPaneListing(options.commandGateway, {
          pane: options.pane(), tab, refreshWorkspace: options.refreshWorkspace,
          refetch: () => fetchPanelProjection(options.queryCore, tab, request),
          publish: (projection) => publish(seq, tab, request, projection),
        });
        if (outcome === "published") options.onAddressedPublished?.();
        return outcome;
      } catch (error) {
        fail(seq, tab, error);
        return "failed";
      } finally { settle(seq); }
    },

    /**
     * Close results for `tab`, the tab this pane showed when the user
     * clicked (workspace-find-redesign 4.3). `close` is the pane-chrome
     * action (`closeFindResults`), which names the tab itself and never
     * activates it. Sequenced like every other chrome-changing action, so an
     * older in-flight fetch cannot repaint the fed view over the restored
     * folder; published only while the pane still shows `tab`. A refusal
     * rejects to the caller (who reports it locally) instead of turning the
     * pane into a failed listing — the fed view it shows is still true.
     */
    async exitFindResults(
      tab: number,
      request: WindowRequest,
      close: (intent: PaneChromeActionIntent) => Promise<AddressedOutcome>,
    ): Promise<AddressedOutcome> {
      if (tab !== options.tab()) return "stale";
      const seq = ++sequence;
      try {
        const outcome = await close({
          pane: options.pane(), tab, refreshWorkspace: options.refreshWorkspace,
          refetch: () => fetchPanelProjection(options.queryCore, tab, request),
          publish: (projection) => publish(seq, tab, request, projection),
        });
        if (outcome === "published") options.onAddressedPublished?.();
        return outcome;
      } catch (error) {
        // A refused close changed nothing, so it must not strand a fetch
        // that was already reading this pane: when nothing newer started,
        // hand the sequence back to it.
        if (sequence === seq) sequence = seq - 1;
        throw error;
      } finally { settle(seq); }
    },

    /** Optional cached-capacity refresh: merge chrome without touching listing state. */
    async refreshChrome(): Promise<void> {
      const revision = ++capacitySequence;
      if (
        options.publishChrome == null
        || (settledSequence === sequence && publishedSequence !== sequence)
      ) return;
      return new Promise((settle) => {
        capacityWaiters.push({ revision, settle });
        startCapacityRefresh();
      });
    },
  };
}
