/**
 * The N14 unavailable-route pane (workspace-network-recovery, task 5.1).
 *
 * A remote destination that cannot currently be listed keeps its breadcrumb,
 * its cause-specific recovery actions, and an honest footer — never a local
 * path substitution, and never invented rows: `Query::ListWindow` refuses
 * Unavailable tabs with a typed error, so no cached listing crosses the wire
 * and the stale-context line is the whole truth the pane can show (see
 * `recoveryPane.ts`'s header).
 *
 * DOM glue only. The cause → (label, actions) mapping, the breadcrumb trail,
 * the retry plan and the Stop outcome copy are all pure in
 * `./recoveryPane.ts`. Every action is a typed command on the shell's one
 * `CoreCommandGateway`; reads go through the injectable `queryCore` so a
 * rendered-DOM test can script core's answers.
 *
 * The pane steals nothing from its sibling: it mounts no focus, opens no
 * dialog of its own, and every navigation it offers is pane-addressed
 * (`NavigateRoute` / `locations.open` carry this pane's side).
 */
import { createSignal, For, onMount, Show } from "solid-js";

import { query as defaultQueryCore } from "../api";
import type { CoreCommandGateway } from "../coreCommandGateway";
import type {
  ConnectionInfo,
  LocationInfo,
  PaneSide,
  Query,
  QueryResult,
  RecoveryTabSnapshot,
} from "../generated/api";
import { PHOSPHOR_VIEWBOX, phosphorPaths } from "../icons/phosphor";
import { openSmbMountAssistance } from "../overlays/smbMount";
import { providerChipClass, providerGlyph } from "./paneLocations";
import {
  paneBreadcrumbTestId,
  paneFooterTestId,
  paneRecoveryOutcomeTestId,
  paneStaleContextTestId,
  paneStopRetryTestId,
  paneUnavailableTestId,
} from "./paneTestIds";
import {
  connectionForRemote,
  homeLocationId,
  liveRetryFor,
  planRecoveryRetry,
  staleContextCopy,
  unavailableBreadcrumbs,
  unavailablePresentation,
  type UnavailableAction,
  type UnavailableRoute,
} from "./recoveryPane";

export interface UnavailablePanelProps {
  /** The tab's Unavailable route — cause, retained path and endpoint identity. */
  route: UnavailableRoute;
  side: PaneSide;
  tab: number;
  /** This tab's recovery row, carrying the live retry ref when one is running. */
  row: RecoveryTabSnapshot | null;
  /** The stored Stop-retrying outcome still visible for this tab, or null. */
  stopOutcome: string | null;
  commandGateway: CoreCommandGateway;
  /** Re-read the shell's workspace snapshot after a route-changing command. */
  refreshWorkspace: () => Promise<unknown>;
  /** Open Saved connections — the per-record reasons and Sign in live there. */
  onOpenConnections: () => void;
  /** Dispatch Stop retrying for this tab's live attempt (shell-owned handler). */
  onStopRetrying: (row: RecoveryTabSnapshot) => void;
  /** Injectable reads, so a rendered-DOM test can script core's answers. */
  queryCore?: (query: Query) => Promise<QueryResult>;
}

export function UnavailablePanel(props: UnavailablePanelProps) {
  const queryCore = props.queryCore ?? defaultQueryCore;
  const [connections, setConnections] = createSignal<ConnectionInfo[]>([]);
  const [locations, setLocations] = createSignal<LocationInfo[]>([]);
  const [busy, setBusy] = createSignal<string | null>(null);
  const [error, setError] = createSignal<string | null>(null);

  const paneLabel = () => (props.side === "left" ? "Left pane" : "Right pane");
  const remote = () => props.route.remote ?? null;
  const presentation = () =>
    unavailablePresentation(props.route.cause, remote()?.host ?? null);
  const nickname = () =>
    connectionForRemote(remote(), connections())?.nickname ?? null;
  const crumbs = () => unavailableBreadcrumbs(props.route, nickname());
  const retry = () => liveRetryFor(props.row);
  const providerKind = () =>
    remote()?.protocol === "smb" ? ("Network" as const) : ("Sftp" as const);

  onMount(() => {
    // Both reads are best-effort: without them the pane still renders every
    // route-carried fact, with the endpoint-label fallback and the Go to Home
    // root navigation instead of the saved nickname and Home location.
    void queryCore("Connections")
      .then((result) => {
        if ("Connections" in result) setConnections([...result.Connections]);
      })
      .catch(() => undefined);
    void queryCore("Locations")
      .then((result) => {
        if ("Locations" in result) setLocations([...result.Locations]);
      })
      .catch(() => undefined);
  });

  function fail(err: unknown): void {
    setError(err instanceof Error ? err.message : String(err));
  }

  /** Pane-addressed navigation: this pane's side rides the command, so a
   *  breadcrumb or Go to Home can never navigate the sibling pane's tab. */
  async function navigate(target: string): Promise<void> {
    setError(null);
    try {
      await props.commandGateway.dispatch({
        NavigateRoute: { pane: props.side, route: { kind: "file", path: target } },
      });
      await props.refreshWorkspace();
    } catch (err) {
      fail(err);
    }
  }

  async function goHome(): Promise<void> {
    const home = homeLocationId(locations());
    if (home == null) {
      // No System location was read — `/` is the always-listable local root.
      await navigate("/");
      return;
    }
    setError(null);
    try {
      await props.commandGateway.execute("locations.open", { id: home, pane: props.side });
      await props.refreshWorkspace();
    } catch (err) {
      fail(err);
    }
  }

  async function retryConnection(): Promise<void> {
    const plan = planRecoveryRetry(remote(), connections());
    if (plan.kind === "details") {
      // No saved endpoint to reconnect with — the details surface is the
      // honest next step, not a blind retry.
      props.onOpenConnections();
      return;
    }
    if (plan.kind === "connect") {
      await props.commandGateway.execute("connections.connect", { nickname: plan.nickname });
    } else {
      await openSmbMountAssistance(
        plan.host,
        plan.share,
        (id, args) => props.commandGateway.execute(id, args),
        props.side,
      );
    }
    await props.refreshWorkspace();
  }

  async function runAction(action: UnavailableAction): Promise<void> {
    if (busy() != null) return;
    setError(null);
    if (action.id === "details") {
      props.onOpenConnections();
      return;
    }
    setBusy(action.id);
    try {
      if (action.id === "retry") await retryConnection();
      else await goHome();
    } catch (err) {
      fail(err);
    } finally {
      setBusy(null);
    }
  }

  return (
    <div class="panel panel--unavailable">
      <div class="panel__path-filter">
        <div class="panel__chrome">
          <nav
            class="panel__breadcrumbs"
            aria-label={`${paneLabel()} location`}
            data-testid={`pane-${props.side}-breadcrumbs`}
          >
            <For each={crumbs()}>
              {(crumb, index) => (
                <>
                  <Show when={index() > 0}>
                    <span class="panel__breadcrumb-separator" aria-hidden="true">
                      <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor">
                        <path d={phosphorPaths.caretRight} />
                      </svg>
                    </span>
                  </Show>
                  <Show
                    when={crumb.target != null}
                    fallback={
                      <span
                        class="panel__breadcrumb-static"
                        aria-current={
                          index() === crumbs().length - 1 ? "location" : undefined
                        }
                      >
                        {crumb.label}
                      </span>
                    }
                  >
                    <button
                      type="button"
                      data-testid={paneBreadcrumbTestId(props.side, index())}
                      aria-current={
                        index() === crumbs().length - 1 ? "location" : undefined
                      }
                      aria-label={crumb.label}
                      onClick={() => void navigate(crumb.target!)}
                    >
                      <Show when={index() === 0 && remote() != null} fallback={crumb.label}>
                        <span
                          class={providerChipClass(providerKind())}
                          data-testid={`pane-${props.side}-provider`}
                        >
                          <svg
                            class="panel__provider-icon"
                            viewBox={PHOSPHOR_VIEWBOX}
                            fill="currentColor"
                            aria-hidden="true"
                          >
                            <For each={providerGlyph(providerKind()).paths}>
                              {(path) => <path d={path} />}
                            </For>
                          </svg>
                          {crumb.label}
                        </span>
                      </Show>
                    </button>
                  </Show>
                </>
              )}
            </For>
          </nav>
        </div>
      </div>
      <div
        class="empty-state"
        classList={{ "empty-state--danger": presentation().tone === "error" }}
        data-testid={paneUnavailableTestId(props.side)}
        data-unavailable-cause={props.route.cause}
      >
        <svg
          class="empty-state__icon"
          viewBox={PHOSPHOR_VIEWBOX}
          fill="currentColor"
          aria-hidden="true"
        >
          <path d={phosphorPaths.warning} />
        </svg>
        <p class="empty-state__title">{presentation().title}</p>
        <p class="empty-state__hint">{presentation().detail}</p>
        <p
          class="empty-state__hint panel__stale-context"
          data-testid={paneStaleContextTestId(props.side)}
          data-cached-context={props.route.has_cached_context === true ? "true" : "false"}
        >
          {staleContextCopy(props.route.has_cached_context === true)}
        </p>
        <div class="empty-state__actions">
          <For each={presentation().actions}>
            {(action) => (
              <button
                type="button"
                class="empty-state__action"
                classList={{ "empty-state__action--primary": action.primary }}
                data-testid={`pane-${props.side}-unavailable-${action.id}`}
                data-action-id={action.id}
                disabled={busy() != null}
                onClick={() => void runAction(action)}
              >
                {action.label}
              </button>
            )}
          </For>
          <Show when={retry() != null && props.row != null}>
            <button
              type="button"
              class="empty-state__action"
              data-testid={paneStopRetryTestId(props.side)}
              disabled={busy() != null}
              onClick={() => {
                const row = props.row;
                if (row != null) props.onStopRetrying(row);
              }}
            >
              Stop retrying
            </button>
          </Show>
        </div>
        <Show when={props.stopOutcome}>
          {(text) => (
            <p
              class="panel__recovery-outcome"
              role="status"
              data-testid={paneRecoveryOutcomeTestId(props.side)}
            >
              {text()}
            </p>
          )}
        </Show>
        <Show when={error()}>
          {(text) => (
            <p class="panel__error" role="alert" data-testid={`pane-${props.side}-unavailable-error`}>
              {text()}
            </p>
          )}
        </Show>
      </div>
      <footer class="panel__footer" data-testid={paneFooterTestId(props.side)}>
        <span class="panel__footer-summary" />
        <section
          class="panel__capacity"
          data-testid={`pane-${props.side}-capacity`}
          data-capacity-state="unavailable"
        >
          {/* Truthful capacity: an unavailable endpoint has no readable free
              space, and quoting the last cached number would read as live. */}
          <span class="panel__capacity-unavailable">Capacity unavailable</span>
        </section>
      </footer>
    </div>
  );
}
