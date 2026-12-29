/**
 * Locations — the compact known-place switcher, opened by the pane's
 * drive-menu button or `panel.drive_menu` (Alt+F1 → left, Alt+F2 → right).
 *
 * This is a menu for one pane, not a workspace-blocking dialog: it is
 * non-modal and anchored under the invoking pane's chrome, Esc and
 * click-outside dismiss, and the single `onClose` path tells confirm from
 * cancel via `confirmed`.
 *
 * It answers "which place I already know, and in which pane?" — This device,
 * Saved and, only when needed, Other connected, deduplicated by endpoint, with
 * one short state per row and a pinned Browse network / Connect footer.
 * Exploration is the pane's Network route
 * (`panel/CataloguePanel.tsx`), so opening this menu starts no discovery, no
 * share browse and no capacity read.
 */
import { createEffect, createSignal, For, onCleanup, onMount, Show } from "solid-js";

import { addressDraft, explicitNetworkAddress, networkAddressFilter } from "./addNetworkLocation";
import { NetworkIcon } from "../panel/NetworkUi";
import { query } from "../api";
import type { CatalogueMount } from "../generated/api";
import { PHOSPHOR_VIEWBOX, phosphorPaths } from "../icons/phosphor";
import type { ExecutedPane } from "../keys/resolver";
import { providerGlyph } from "../panel/paneLocations";
import { paneDriveMenuTestId } from "../panel/paneTestIds";
import { coreCommands } from "../coreCommandGateway";
import { closeShellDialog } from "./dialog";
import { trapTabFocus } from "./focusTrap";
import {
  clampLocationsIndex,
  handleManualNetworkLocationKey,
  manualNetworkLocationActivation,
  routeLocationActivation,
  type LocationActivation,
} from "./locations";
import {
  browseNetworkInPane,
  composeSwitcherGroups,
  loadSwitcherSnapshot,
  matchSwitcherActions,
  openSwitcherRow,
  switcherBoundsCopy,
  switcherRowAriaLabel,
  type SwitcherActionId,
  type SwitcherBounds,
  type SwitcherRow,
  type SwitcherSnapshot,
} from "./locationsSwitcher";
import { openTrashInPane } from "../panel/trashPanel";
import type { NetworkLocationDraft } from "./addNetworkLocation";

export interface LocationsOverlayProps {
  /** Pane the drive-menu button / chord targeted. Alt+F1 left, Alt+F2 right. */
  pane: ExecutedPane;
  /** Changes whenever core publishes a new `LocationsChanged` generation. */
  locationsRevision: number;
  /** After a successful open/connect — parent closes + refetches workspace. */
  onConfirm: (commandId: "locations.open" | "connections.connect" | "locations.browse_network" | "trash.open") => void;
  /** Manual setup opens the existing typed network-location form. */
  onNetworkLocation: (draft: NetworkLocationDraft) => void;
  /** Manage saved opens the existing saved-locations editor. */
  onManageSaved: (nickname?: string) => void;
  /** More than one mount is an explicit question, never a guess. */
  onChooseMount: (row: SwitcherRow, candidates: CatalogueMount[]) => void;
  onCancel: () => void;
}

const EMPTY_BOUNDS: SwitcherBounds = { truncated: false, retainedTotal: 0, matchedTotal: 0 };

export function LocationsOverlay(props: LocationsOverlayProps) {
  const [snapshot, setSnapshot] = createSignal<SwitcherSnapshot | null>(null);
  const [needle, setNeedle] = createSignal("");
  const [selected, setSelected] = createSignal(0);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [loadError, setLoadError] = createSignal<string | null>(null);
  let dialogRef: HTMLDialogElement | undefined;
  /** Set before `.close()` so the single `onClose` path can tell confirm from cancel. */
  let confirmed: LocationActivation = null;
  let alive = true;
  let read = 0;

  function sections() {
    const current = snapshot();
    if (current == null) return [];
    return composeSwitcherGroups({
      locations: current.locations,
      catalogue: current.catalogue,
      filter: networkAddressFilter(needle()),
    });
  }

  function rows(): SwitcherRow[] {
    return sections().flatMap((section) => section.rows);
  }

  function bounds(): SwitcherBounds {
    const current = snapshot();
    if (current == null) return EMPTY_BOUNDS;
    return { ...current.bounds, matchedTotal: rows().length };
  }

  /** The menu's own actions the filter leaves on offer (NW4). */
  function actions(): SwitcherActionId[] {
    return matchSwitcherActions(needle());
  }

  /** Rows first, then the actions, in the order they are drawn. */
  const addressOffer = () => {
    const value = needle().trim();
    const canonical = networkAddressFilter(value);
    if (rows().some(row => row.detail === canonical)) return false;
    return value !== "" && (explicitNetworkAddress(value)
      || (!rows().length && !actions().length && /^[\w.-]+$/.test(value)));
  };

  function addressLabel() {
    try {
      const draft = addressDraft(needle());
      if (!draft.host) return explicitNetworkAddress(needle()) ? "Check address" : "Choose how to connect";
      return draft.type === "smb" ? draft.share ? "Open Windows share" : "Browse shared folders"
        : "Connect with " + draft.type.toUpperCase();
    } catch { return "Check address"; }
  }

  function useAddress() {
    try {
      confirmed = { kind: "network-location", draft: addressDraft(needle()) };
      requestClose();
    } catch (reason) {
      setNeedle("");
      setError(reason instanceof Error ? reason.message : String(reason));
    }
  }

  function itemCount(): number {
    return Number(addressOffer()) + rows().length + actions().length;
  }

  function highlight(): number {
    return clampLocationsIndex(selected(), itemCount());
  }

  function actionIndex(id: SwitcherActionId): number {
    return Number(addressOffer()) + rows().length + actions().indexOf(id);
  }

  const actionActive = (id: SwitcherActionId) => actions().includes(id) && actionIndex(id) === highlight();
  const itemId = (index: number) => `locations-item-${props.pane}-${index}`;

  function runAction(id: SwitcherActionId) {
    if (id === "browse") browseNetwork();
    else if (id === "trash") openTrash();
    else if (id === "connect") addNetworkLocation();
    else if (id === "manage") manageSaved();
  }

  /** Enter opens the highlighted item, and nothing when nothing matches. */
  function activateHighlighted() {
    if (addressOffer() && highlight() === 0) { useAddress(); return; }
    const index = highlight() - Number(addressOffer());
    const row = rows()[index];
    if (row != null) void pick(row);
    else {
      const action = actions()[index - rows().length];
      if (action != null) runAction(action);
    }
  }

  function requestClose() {
    closeShellDialog(dialogRef);
  }

  /** Queries only — the switcher costs nothing to open. */
  async function reload(): Promise<void> {
    const current = ++read;
    try {
      const loaded = await loadSwitcherSnapshot({ commandGateway: coreCommands });
      if (alive && current === read) {
        setSnapshot(loaded);
        setLoadError(null);
        const hasWorktrees = loaded.locations.some(
          (item) => item.action === "open" && item.kind === "GitWorktree",
        );
        if (!hasWorktrees) {
          void query("GitWorktrees")
            .then((result) => {
              if (
                alive
                && current === read
                && typeof result === "object"
                && result !== null
                && "GitWorktrees" in result
                && typeof result.GitWorktrees === "object"
                && result.GitWorktrees !== null
                && "Ready" in result.GitWorktrees
                && result.GitWorktrees.Ready.worktrees.length > 0
              ) {
                return loadSwitcherSnapshot({ commandGateway: coreCommands }).then((refreshed) => {
                  if (alive && current === read) setSnapshot(refreshed);
                });
              }
              return undefined;
            })
            .catch(() => {});
        }
      }
    } catch (err) {
      if (alive && current === read) setLoadError(err instanceof Error ? err.message : String(err));
    }
  }

  async function pick(row: SwitcherRow) {
    if (busy() || row.action.kind === "none") return;
    setBusy(true);
    setError(null);
    try {
      const outcome = await openSwitcherRow(row, props.pane, coreCommands);
      if (!alive) return;
      if (outcome.kind === "choose-mount") {
        confirmed = null;
        props.onChooseMount(row, outcome.candidates);
        requestClose();
        return;
      }
      if (outcome.kind === "none") {
        setBusy(false);
        return;
      }
      if (!dialogRef?.open) return;
      confirmed = {
        kind: "command",
        commandId: outcome.kind === "opened" ? "locations.open" : "connections.connect",
      };
      requestClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setBusy(false);
    }
  }

  function browseNetwork() {
    if (busy()) return;
    setBusy(true);
    setError(null);
    void browseNetworkInPane(props.pane, coreCommands)
      .then(() => {
        if (!alive || !dialogRef?.open) return;
        confirmed = { kind: "command", commandId: "locations.browse_network" };
        requestClose();
      })
      .catch((err: unknown) => {
        setError(err instanceof Error ? err.message : String(err));
        setBusy(false);
      });
  }

  function openTrash() {
    if (busy()) return;
    setBusy(true);
    setError(null);
    void openTrashInPane(props.pane, coreCommands)
      .then(() => {
        if (!alive || !dialogRef?.open) return;
        confirmed = { kind: "command", commandId: "trash.open" };
        requestClose();
      })
      .catch((err: unknown) => {
        setError(err instanceof Error ? err.message : String(err));
        setBusy(false);
      });
  }

  function addNetworkLocation() {
    if (busy()) return;
    confirmed = manualNetworkLocationActivation();
    requestClose();
  }

  function manageSaved(nickname?: string) {
    if (busy()) return;
    confirmed = null;
    props.onManageSaved(nickname);
    requestClose();
  }

  function onDialogClose() {
    const outcome = confirmed;
    confirmed = null;
    routeLocationActivation(outcome, {
      onCancel: props.onCancel,
      onCommand: (commandId) =>
        props.onConfirm(commandId as "locations.open" | "connections.connect" | "locations.browse_network" | "trash.open"),
      onNetworkLocation: props.onNetworkLocation,
    });
  }

  /**
   * Focus stays in the filter field: the arrows move a highlight, so typing
   * keeps filtering after an arrow, and Tab stays inside the menu
   * (review 2026-11-19, NW5).
   */
  function onKeyDown(event: KeyboardEvent) {
    event.stopPropagation();
    if (event.defaultPrevented) return;
    if (event.key === "Escape") { event.preventDefault(); requestClose(); return; }
    if (trapTabFocus(dialogRef, event)) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      setSelected(clampLocationsIndex(highlight() + (event.key === "ArrowDown" ? 1 : -1), itemCount()));
      queueMicrotask(() => {
        const active = dialogRef?.querySelector<HTMLElement>("[data-location-active]");
        if (typeof active?.scrollIntoView === "function") active.scrollIntoView({ block: "nearest" });
      });
    } else if (event.key === "Enter" && !(event.target instanceof HTMLButtonElement)) {
      event.preventDefault();
      activateHighlighted();
    }
  }

  createEffect(() => {
    void props.locationsRevision;
    void reload();
  });

  onMount(() => {
    // Non-modal: anchored to the invoking pane's chrome, not screen-centered.
    dialogRef?.show();
    const anchor = document.querySelector(`[data-testid="${paneDriveMenuTestId(props.pane)}"]`);
    const rect = anchor?.getBoundingClientRect();
    if (dialogRef && rect) {
      dialogRef.style.top = `${Math.round(rect.bottom) + 4}px`;
      dialogRef.style.left = `${Math.max(8, Math.min(Math.round(rect.left), window.innerWidth - dialogRef.offsetWidth - 8))}px`;
    } else if (dialogRef) {
      // No chrome button to anchor to (e.g. QuickView replaced the panel):
      // fall back to a plain centered position rather than the viewport corner.
      dialogRef.style.top = "15%";
      dialogRef.style.left = "50%";
      dialogRef.style.transform = "translateX(-50%)";
    }
    dialogRef?.querySelector("input")?.focus();
    const onPointerDown = (event: PointerEvent) => {
      if (dialogRef && event.target instanceof Node && !dialogRef.contains(event.target)) {
        requestClose();
      }
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    onCleanup(() => {
      alive = false;
      read += 1;
      document.removeEventListener("pointerdown", onPointerDown, true);
    });
  });

  return (
    <dialog
      ref={dialogRef}
      class="locations-menu"
      data-testid="locations-overlay"
      data-pane={props.pane}
      aria-label={`${props.pane === "left" ? "Left" : "Right"} pane locations`}
      onClose={onDialogClose}
      onKeyDown={onKeyDown}
    >
      <div class="locations-menu__filter">
        <NetworkIcon name="search" />
        <input
          type="search"
          placeholder="Go to a folder or server…"
          aria-label="Filter locations"
          aria-controls={`locations-list-${props.pane}`}
          aria-activedescendant={itemCount() > 0 ? itemId(highlight()) : undefined}
          value={needle()}
          onInput={(event) => {
            setNeedle(event.currentTarget.value);
            setSelected(0);
          }}
        />
      </div>
      <div class="locations-menu__body">
        <Show when={error()}>
          {(text) => <p class="locations-menu__error" role="alert">{text()}</p>}
        </Show>
        <Show when={loadError()}>
          {(text) => <p class="locations-menu__error" role="alert">{text()}</p>}
        </Show>
        <Show when={snapshot()} fallback={
          <Show when={loadError() == null}>
            <p class="locations-menu__empty">Loading locations…</p>
          </Show>
        }>
          <ul class="locations-menu__list" id={`locations-list-${props.pane}`} aria-label="Known locations">
            <Show when={addressOffer()}>
              <li class="locations-menu__row" role="button" id={itemId(0)}
                classList={{ "locations-menu__row--active": highlight() === 0 }}
                data-location-active={highlight() === 0 ? "" : undefined}
                tabIndex={-1} data-location-focus onClick={useAddress}>
                <NetworkIcon name="net" />
                <span class="locations-menu__row-main"><span class="locations-menu__row-title">{addressLabel()}</span>
                  <span class="locations-menu__row-id">{addressLabel() === "Check address" ? "Review the address" : needle()}</span>
                </span>
              </li>
            </Show>
            <For each={sections()}>
              {(section) => (
                <>
                  <li class="locations-menu__section" role="presentation">{section.title === "Saved" ? "Network" : section.title === "Other connected" ? "Connected this session" : section.title}</li>
                  <For each={section.rows}>
                    {(row) => {
                      // By key: every read composes fresh row objects.
                      const index = () => Number(addressOffer()) + rows().findIndex((candidate) => candidate.key === row.key);
                      return (
                        <li
                          class="locations-menu__row"
                          classList={{
                            "locations-menu__row--active": index() === highlight(),
                            "locations-menu__row--inert": row.action.kind === "none",
                          }}
                          id={itemId(index())}
                          data-location-active={index() === highlight() ? "" : undefined}
                          data-row-key={row.key}
                        >
                          <span class="locations-menu__item" role="button" tabIndex={-1} data-location-focus
                          aria-disabled={row.action.kind === "none"}
                          aria-label={switcherRowAriaLabel(row)}
                          onClick={() => {
                            setSelected(index());
                            void pick(row);
                          }}
                        >
                          <Show when={section.title === "Saved" || section.title === "Other connected"} fallback={
                          <svg
                            class="locations-menu__provider-icon"
                            data-testid="location-provider-glyph"
                            viewBox={PHOSPHOR_VIEWBOX}
                            fill="currentColor"
                            aria-hidden="true"
                          >
                            <For each={providerGlyph(row.glyph).paths}>
                              {(path) => <path d={path} />}
                            </For>
                          </svg>}>
                            <NetworkIcon name={row.glyph === "Sftp" ? "terminal" : "share"} />
                          </Show>
                          <span class="locations-menu__row-main">
                            <span class="locations-menu__row-title">{row.label}</span>
                            <Show when={row.detail}>
                              <span class="locations-menu__row-id">{row.detail}</span>
                            </Show>
                            {/* Cached capacity only, and only when the platform
                                actually measured it — never an invented 0 B. */}
                            <Show when={row.capacityCopy}>
                              {(copy) => <span class="locations-menu__capacity">{copy()}</span>}
                            </Show>
                            <Show when={row.usedRatio != null}>
                              <span
                                class="locations-menu__space-track"
                                data-testid="location-space-track"
                                aria-hidden="true"
                              >
                                <span
                                  class="locations-menu__space-fill"
                                  data-testid="location-space-fill"
                                  style={{ width: `${(row.usedRatio ?? 0) * 100}%` }}
                                />
                              </span>
                            </Show>
                          </span>
                          <span class="locations-menu__row-availability" data-connected={row.state === "Connected"}>
                            <Show when={row.state === "Connected"}><NetworkIcon name="ok" /></Show>
                            {row.actionCopy || row.state}
                          </span>
                          </span>
                          <Show when={section.title === "Saved"}>
                            <button type="button" class="net-more" aria-label={`Manage ${row.label}`}
                              onClick={event => { event.stopPropagation(); manageSaved(row.action.kind === "connect" ? row.action.nickname : row.label); }}>⋯</button>
                          </Show>
                        </li>
                      );
                    }}
                  </For>
                </>
              )}
            </For>
            <Show when={actions().includes("trash")}>
            <li
              class="locations-menu__row locations-menu__row--action"
              classList={{ "locations-menu__row--active": actionActive("trash") }}
              role="button"
              id={itemId(actionIndex("trash"))}
              tabIndex={-1}
              data-location-focus
              data-location-active={actionActive("trash") ? "" : undefined}
              data-testid="switcher-open-trash"
              aria-label="Trash"
              onClick={openTrash}
            >
              <svg class="locations-menu__provider-icon" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
                <path d="M216,48H176V40a24,24,0,0,0-24-24H104A24,24,0,0,0,80,40v8H40a8,8,0,0,0,0,16h8V208a16,16,0,0,0,16,16H192a16,16,0,0,0,16-16V64h8a8,8,0,0,0,0-16ZM96,40a8,8,0,0,1,8-8h48a8,8,0,0,1,8,8v8H96Zm96,168H64V64H192ZM112,104v64a8,8,0,0,1-16,0V104a8,8,0,0,1,16,0Zm48,0v64a8,8,0,0,1-16,0V104a8,8,0,0,1,16,0Z" />
              </svg>
              <span class="locations-menu__row-main">
                <span class="locations-menu__row-title">Trash</span>
              </span>
              <svg class="locations-menu__chevron" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
                <path d={phosphorPaths.caretRight} />
              </svg>
            </li>
            </Show>
            <Show when={actions().includes("manage")}>
              <li
                class="locations-menu__row locations-menu__row--action"
                classList={{ "locations-menu__row--active": actionActive("manage") }}
                role="button"
                id={itemId(actionIndex("manage"))}
                tabIndex={-1}
                data-location-focus
                data-location-active={actionActive("manage") ? "" : undefined}
                data-testid="switcher-manage-saved"
                onClick={() => manageSaved()}
              >
                <svg class="locations-menu__provider-icon" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
                  <path d={phosphorPaths.gear} />
                </svg>
                <span class="locations-menu__row-main">
                  <span class="locations-menu__row-title">Manage saved locations</span>
                </span>
                <svg class="locations-menu__chevron" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
                  <path d={phosphorPaths.caretRight} />
                </svg>
              </li>
            </Show>
          </ul>
          <Show when={itemCount() === 0}>
            <p class="locations-menu__status" role="status">No known location matches.</p>
          </Show>
          <Show when={switcherBoundsCopy(bounds(), needle())}>
            {(copy) => <p class="locations-menu__status" role="status">{copy()}</p>}
          </Show>
        </Show>
      </div>
      <div class="locations-menu__footer">
        <Show when={actions().includes("browse")}>
          <button type="button" class="locations-menu__link" classList={{ "locations-menu__link--active": actionActive("browse") }}
            id={itemId(actionIndex("browse"))} data-testid="switcher-browse-network" data-location-focus data-location-active={actionActive("browse") ? "" : undefined}
            disabled={busy()} onClick={browseNetwork}><NetworkIcon name="net" /> Browse network</button>
        </Show>
        <Show when={actions().includes("connect")}>
        <button
          type="button"
          class="locations-menu__link locations-menu__link--connect"
          classList={{ "locations-menu__link--active": actionActive("connect") }}
          id={itemId(actionIndex("connect"))} data-location-active={actionActive("connect") ? "" : undefined}
          disabled={busy()}
          data-testid="add-network-location-action"
          data-location-focus
          onKeyDown={(event) => handleManualNetworkLocationKey(event, addNetworkLocation)}
          onClick={addNetworkLocation}
        >
          <NetworkIcon name="plus" /> Connect…
        </button>
        </Show>
      </div>
      {/* The reference closes the menu with its keyboard legend. It names the
          keys this dialog actually handles; it is decoration for the reader,
          so it is hidden from assistive tech, which already hears the roles. */}
      <p class="locations-menu__hints" aria-hidden="true">
        <span><span class="locations-menu__key">↑↓</span> Choose</span>
        <span><span class="locations-menu__key">Enter</span> Open</span>
        <span><span class="locations-menu__key">Esc</span> Close</span>
      </p>
      <Show when={busy()}>
        <p class="locations-menu__busy" role="status">Working…</p>
      </Show>
    </dialog>
  );
}
