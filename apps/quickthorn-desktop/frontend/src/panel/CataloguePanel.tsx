/**
 * The Network and Server pane bodies (workspace-network-browser, N02/N03).
 *
 * DOM glue only. Every fact rendered here is a core projection read by
 * `cataloguePanel.ts`, and every action is a typed command on the shell's one
 * `CoreCommandGateway`. The pane never probes the network, never reads
 * capacity, and never decides for itself what an endpoint supports: the row's
 * `capabilities` do, so a control that is disabled is disabled because the
 * running platform said so.
 *
 * Both bounded catalogue windows share one list and cursor.
 */
import { writeClipboardText } from "../clipboard/text";
import { createEffect, createMemo, createSignal, For, on, onCleanup, Show } from "solid-js";

import { ContextMenu } from "../context-menu/ContextMenu";
import { catalogueKeyAction, moveCatalogueKeyCursor, registerCatalogueKeys, type CatalogueKeyAction } from "./catalogueKeys";
import type { CoreCommandGateway } from "../coreCommandGateway";
import type {
  CatalogueMount,
  CatalogueRow,
  DiscoveryStatusSnapshot,

  NetworkShare,
  NetworkShares,
  PaneRoute,
  PaneSide,
} from "../generated/api";
import { PHOSPHOR_VIEWBOX, phosphorPaths } from "../icons/phosphor";
import { editLocationDraft } from "../overlays/savedLocationDrafts";
import { NetworkFooter, NetworkHeader, NetworkIcon } from "./NetworkUi";
import {
  addressDraft, explicitNetworkAddress, networkAddressFilter,
  defaultSftpNetworkLocationDraft,
  type NetworkLocationDraft,
} from "../overlays/addNetworkLocation";
import {
  catalogueRowActions,
  readSavedRecord,
  catalogueRowAriaLabel,
  catalogueRowMenuTestId,
  catalogueRowSecondary,
  catalogueRowState,
  catalogueTypeLabel,
  catalogueTypeScheme,
  createCatalogueController,
  discoveryPresentation,
  type CatalogueControllerDeps,
  prefersSignInAction,
  resolveCatalogueCursor,
  shareRowAriaLabel,
  shareRowState,
  shareViewState,
  shouldAutoBrowseShares,
  unsupportedRowDetail,
  type CatalogueActivation,
} from "./cataloguePanel";
import { signInToSmbServer, type SmbSignInOutcome } from "./smbSignIn";

export interface CataloguePanelProps {
  /** The tab's typed route: `network` or `server`. */
  route: PaneRoute;
  side: PaneSide;
  /** Injectable reads, so a rendered-DOM test can script core's answers. */
  queryCore?: CatalogueControllerDeps["queryCore"];
  readOutcomes?: CatalogueControllerDeps["readOutcomes"];
  wait?: CatalogueControllerDeps["wait"];
  /** Injectable OS SMB sign-in trigger for rendered-DOM tests. */
  signInServer?: (host: string) => Promise<SmbSignInOutcome>;
  /** Bumped by `Event::LocationsChanged`; catalogue facts are re-read on it. */
  revision: number;
  commandGateway: CoreCommandGateway;
  /**
   * Re-read the shell's workspace snapshot.
   *
   * The gateway does not refetch it, so a route this pane changes itself is
   * invisible until something asks core again. Every catalogue-owned command
   * that moves the route goes through here — the same path the rest of the
   * shell uses after a command.
   */
  refreshWorkspace: () => Promise<unknown>;
  /** Existing Back command — route history, not a local stack. */
  onBack: () => void;
  onPlaces?: () => void;
  onManageSaved?: (nickname?: string) => void;
  /** Explicit handoff to the existing setup dialog. */
  onNetworkLocation: (draft: NetworkLocationDraft) => void;
  /** More than one mount is an explicit question (N19), for this pane. */
  onChooseMount: (pane: PaneSide, target: OpenTarget, candidates: CatalogueMount[]) => void;
  /** A successful open changed the workspace. */
  onOpened: (draft?: NetworkLocationDraft) => void;
  /** A refused open, with what it addressed — the shell reads its type. */
  onOpenFailure: (pane: PaneSide, target: OpenTarget, error: unknown) => void;
}

/** The minimum a chooser or an error needs to name what was being opened. */
export interface OpenTarget {
  id: string;
  label: string;
  address: string;
}

interface MenuItem {
  id: string;
  label: string;
  disabled?: boolean;
  reason?: string;
  run: () => void;
}

let nextSubscriber = 1;

export function CataloguePanel(props: CataloguePanelProps) {
  const subscriber = nextSubscriber++;
  let loadId = 0;
  const [discovery, setDiscovery] = createSignal<DiscoveryStatusSnapshot | null>(null);
  const [shares, setShares] = createSignal<NetworkShares | null>(null);
  const [cursor, setCursor] = createSignal<string | null>(null);
  const [menuId, setMenuId] = createSignal<string | null>(null);
  const [detailId, setDetailId] = createSignal<string | null>(null);
  /** The partial-discovery error list — a different thing from a row's details. */
  const [errorsOpen, setErrorsOpen] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [signingIn, setSigningIn] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [notice, setNotice] = createSignal<string | null>(null);
  const [draftFilter, setDraftFilter] = createSignal<string | null>(null);

  /** The saved record a row asked to forget; nothing goes until confirmed. */
  const [forgetTarget, setForgetTarget] = createSignal<{ id: string; nickname: string; rowId: string } | null>(null);
  let forgetButton: HTMLButtonElement | undefined;

  async function signInCurrentServer(): Promise<void> {
    const host = serverHost();
    if (!host || signingIn()) return;
    setSigningIn(true);
    setError(null);
    setNotice(null);
    try {
      const outcome = await (props.signInServer ?? signInToSmbServer)(host);
      if (outcome === "authenticated") {
        const current = server();
        if (current) {
          await controller.browseShares(current);
          await reload();
        }
      } else if (outcome === "handed_off") {
        setNotice("Sign in using the OS window, then choose Try again.");
      }
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSigningIn(false);
    }
  }
  let root: HTMLDivElement | undefined;
  let returnFocusId: string | null = null;
  /**
   * The row that last held focus in this pane.
   *
   * `<For>` keys by reference and core hands back fresh row objects, so every
   * re-read rebuilds the row nodes and the browser drops focus to `<body>`.
   * That is the loss this repairs — and only that loss: focus sitting on a
   * live control inside the pane is never taken away from it.
   */
  let lastFocusedRowId: string | null = null;
  /** Hosts this pane already listed by itself; one ask per host. */
  const autoBrowsed = new Set<string>();
  let alive = true;

  const controller = createCatalogueController({
    pane: props.side,
    subscriber,
    commandGateway: props.commandGateway,
    publish: () => {},
    ...(props.queryCore == null ? {} : { queryCore: props.queryCore }),
    ...(props.readOutcomes == null ? {} : { readOutcomes: props.readOutcomes }),
    ...(props.wait == null ? {} : { wait: props.wait }),
  });

  const [allGroups, setGroups] = createSignal<Awaited<ReturnType<typeof controller.sections>>>();
  const routeFilter = () =>
    props.route.kind === "network" || props.route.kind === "server" ? props.route.filter ?? "" : "";
  const filterText = () => draftFilter() ?? routeFilter();
  const groups = createMemo(() => {
    const source = allGroups();
    const text = networkAddressFilter(filterText()).toLowerCase();
    if (!source || !text || props.route.kind !== "network") return source;
    const matches = (row: CatalogueRow) => [row.label, row.address, row.host, ...row.saved_nicknames]
      .some(field => field.toLowerCase().includes(text));
    return {
      ...source,
      saved: source.saved.filter(matches),
      connected: source.connected.filter(matches),
      machines: new Map([...source.machines].filter(([, services]) => services.some(matches))),
    };
  });
  const nearby = createMemo(() => Array.from(groups()?.machines.values() ?? [], services => services[0]!));
  const rows = createMemo(() => [...(groups()?.saved ?? []), ...(groups()?.connected ?? []), ...nearby()]);
  const alternatives = createMemo(() => (groups()?.machines.get(serverHost() ?? "") ?? [])
    .filter(row => !row.capabilities.browsable_server));
  const addressOffer = createMemo(() => {
    const value = filterText().trim();
    if (!value || props.route.kind !== "network" || value === routeFilter()) return null;
    if (explicitNetworkAddress(value)) {
      try {
        const draft = addressDraft(value);
        return draft.type === "smb" ? draft.share ? "Open Windows share" : "Browse shared folders"
          : draft.host ? "Connect with " + draft.type.toUpperCase() : "Check address";
      } catch { return "Check address"; }
    }
    return !rows().length && /^[\w.-]+$/.test(value) ? "Choose how to connect" : null;
  });
  const serverHost = () => (props.route.kind === "server" ? props.route.host : null);
  const server = createMemo(() => {
    const host = serverHost();
    return host == null ? null : shares()?.servers.find((item) => item.host === host) ?? null;
  });
  const shareView = createMemo(() => shareViewState(server(), shares(), routeFilter()));
  const serverShares = () => shareView().shares;
  const discoveryState = createMemo(() => discoveryPresentation(discovery() ?? {
    status: { state: "idle" }, observations: [], round: 0, truncated: false, completion: null,
  }));
  function catalogueFooter(): string {
    if (!rows().length && !routeFilter() && discovery()?.status.state === "complete") return "Discovery complete · 0 servers";
    return `${rows().length} ${rows().length === 1 ? "location" : "locations"}`;
  }

  const detailRow = createMemo(() => [...rows(), ...Array.from(groups()?.machines.values() ?? []).flat()].find(row => row.id === detailId()) ?? null);

  /**
   * Resolve the replacement DOM row by core id, never by a stale node.
   *
   * A scan rather than a selector: a row id is core's canonical endpoint
   * string (`ep:smb:host/share`), and building a selector out of it would make
   * focus restoration depend on escaping rules instead of on the id.
   */
  function focusRowById(id: string | null): void {
    if (id == null) return;
    const rows = root?.querySelectorAll<HTMLElement>("[data-row-id]") ?? [];
    for (const candidate of rows) {
      if (candidate.dataset.rowId === id) {
        candidate.focus();
        return;
      }
    }
  }

  function fail(err: unknown): void {
    if (alive) setError(err instanceof Error ? err.message : String(err));
  }

  /**
   * Make a route this pane just changed visible.
   *
   * `CoreCommandGateway.dispatch` does not refetch the shell's `Workspace`, so
   * without this the pane keeps rendering the route object it was last handed
   * and the committed filter and server drill-in look
   * like they did nothing.
   */
  function routeChanged(): Promise<unknown> {
    return props.refreshWorkspace().catch(fail);
  }

  async function reload(): Promise<void> {
    const route = props.route;
    const id = ++loadId;
    if (route.kind === "network") {
      const previousId = cursor();
      const previousIndex = Math.max(0, rows().findIndex((row) => row.id === previousId));
      const [next, state] = await Promise.all([
        controller.sections(route.filter ?? "").catch(fail), controller.readDiscovery().catch(fail),
      ]);
      if (!alive || id !== loadId) return;
      if (next) setGroups(next);
      if (state) setDiscovery(state);
      const resolved = resolveCatalogueCursor(rows(), previousId ?? route.cursor ?? null, previousIndex);
      setCursor(resolved);
      restoreLostRowFocus();
    } else if (route.kind === "server") {
      const services = controller.sections("").catch(fail);
      const snapshot = await controller.readShares().catch(fail);
      if (!alive || id !== loadId) return;
      if (snapshot) setShares(snapshot);
      // A server nobody has listed yet is listed now, with the current
      // sign-in; the user should not have to find a button for it (NW9).
      if (alive && !autoBrowsed.has(route.host) && shouldAutoBrowseShares(route.host, shares())) {
        autoBrowsed.add(route.host);
        const target = server() ?? {
          host: route.host, label: route.host, address: `smb://${route.host}`, shares: [], truncated: false,
        };
        await controller.browseShares(target).catch(fail);
        await controller.readShares().then((snapshot) => alive && setShares(snapshot)).catch(fail);
      }
      const next = await services;
      if (!alive || id !== loadId) return;
      if (next) setGroups(next);
      if (!cursorIds().includes(cursor() ?? "")) setCursor(cursorIds()[0] ?? null);
      restoreLostRowFocus();
    }
  }

  // Explicit dependencies: `reload` reads the cursor and then writes it, so a
  // tracking effect would re-run itself forever. Only the revision and the
  // route may re-read.
  createEffect(on([() => props.revision, () => props.route], () => {
    if (props.route.kind === "server" || draftFilter() === routeFilter()) setDraftFilter(null);
    void reload();
  }));
  onCleanup(() => {
    alive = false;
    void controller.stopDiscovery().catch(() => undefined);
  });

  /** Typing only updates the draft; one commit turns it into a route change. */
  function typeFilter(value: string): void {
    setDraftFilter(value);
    controller.draftFilter(value);
    if (props.route.kind === "network") {
      setCursor(rows()[0]?.id ?? null);
      // A committed filter may have excluded the next search from the core window.
      if (routeFilter() || allGroups()?.truncated) {
        const version = ++loadId;
        const filter = explicitNetworkAddress(value) ? "" : value;
        void controller.sections(filter).then(next => {
          if (!alive || version !== loadId) return;
          setGroups(next);
          setCursor(rows()[0]?.id ?? null);
        }).catch(fail);
      }
    }
  }

  /**
   * Put focus back on the endpoint it was on, when re-rendering took it away.
   *
   * The guard is what keeps this honest: it acts only when focus actually fell
   * out of the document body, so pressing Refresh (which focuses the button)
   * leaves the button focused.
   */
  function restoreLostRowFocus(): void {
    const id = lastFocusedRowId;
    if (id == null) return;
    // An open menu of a rebuilt row takes the focus itself. Focusing the row would close it.
    const open = menuId();
    if (open != null && cursorIds().includes(open)) return;
    const active = document.activeElement;
    if (active != null && active !== document.body) return;
    queueMicrotask(() => {
      if (!alive) return;
      const current = document.activeElement;
      if (current != null && current !== document.body) return;
      focusRowById(id);
    });
  }

  /** One filter control, placed on whichever header line owns this route. */
  function connectAddress(text: string, open = false) {
    try {
      const draft = addressDraft(text);
      if (open && draft.type === "smb" && draft.host) {
        if (draft.share) {
          const saved = allGroups()?.saved.find(row => row.protocol === "smb" &&
            row.host.toLowerCase() === draft.host.toLowerCase() && row.share === draft.share);
          openShare({ host: draft.host, share: draft.share, address: text, mounts: [],
            saved_nicknames: saved?.saved_nicknames ?? [] });
        }
        else void controller.browseServer(draft.host).then(routeChanged).catch(fail);
        return;
      }
      props.onNetworkLocation(draft);
    } catch (reason) {
      setDraftFilter("");
      fail(reason);
    }
  }

  function filterField() {
    return (
      <div class="catalogue__filter">
        <Show when={!filterText()}>
          <svg class="catalogue__filter-icon" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
            <path d={phosphorPaths.magnifyingGlass} />
          </svg>
        </Show>
        <input
          type="search"
          data-testid={props.route.kind === "server" ? "catalogue-share-filter" : "catalogue-filter"}
          aria-label={props.route.kind === "server" ? "Filter shares" : "Filter network locations"}
          placeholder={props.route.kind === "server" ? "Filter shares…" : "Find a location or paste an address…"}
          value={filterText()}
          onInput={(event) => typeFilter(event.currentTarget.value)}
          onBlur={(event) => { if (props.route.kind === "server") commitFilter(event.currentTarget.value); }}
          onKeyDown={(event) => {
            if (event.key !== "Enter") return;
            event.preventDefault();
            event.stopPropagation();
            const value = event.currentTarget.value.trim();
            if (addressOffer() && !explicitNetworkAddress(value) && routeFilter()) commitFilter(value);
            else if (addressOffer()) connectAddress(value, true);
            else commitFilter(value);
          }}
        />
      </div>
    );
  }

  function commitFilter(value: string): void {
    setDraftFilter(value);
    void controller.commitFilter(value, props.route).then(routeChanged).catch(fail);
  }

  function closeMenu(): void {
    const id = returnFocusId;
    setMenuId(null);
    focusRowById(id);
  }

  function openMenu(id: string): void {
    returnFocusId = id;
    setMenuId(id);
  }

  async function runActivation(outcome: CatalogueActivation, row: CatalogueRow): Promise<void> {
    if (outcome.kind === "opened") props.onOpened(row.saved_nicknames.length ? undefined : saveDraft(row));
    else if (outcome.kind === "navigated") await routeChanged();
    else if (outcome.kind === "choose-mount") props.onChooseMount(props.side, row, outcome.candidates);
    else if (outcome.kind === "connect-setup") {
      // A row backed by exactly one saved connection opens with that
      // connection's own user, port and folder (review 2026-11-19, NW2).
      const saved = row.saved_nicknames.length === 1 ? row.saved_nicknames[0] : undefined;
      if (saved) {
        const record = await savedRecord(row);
        if (alive) props.onNetworkLocation({ ...editLocationDraft(record), intent: "connect", connectImmediately: true });
        return;
      }
      if (row.protocol === "smb") {
        props.onNetworkLocation({ type: "smb", host: row.host, share: row.share ?? "" });
        return;
      }
      props.onNetworkLocation({
        ...defaultSftpNetworkLocationDraft(),
        ...(row.protocol === "ftp" || row.protocol === "ftps" || row.protocol === "webdav"
          ? { type: row.protocol, unencrypted: row.protocol === "ftp" || row.address.startsWith("dav://"),
              port: row.protocol === "webdav" ? (row.address.startsWith("dav://") ? 80 : 443) : 21 }
          : {}),
        host: row.host,
      });
    } else if (outcome.kind === "unsupported") {
      setDetailId(row.id);
    }
  }

  function activate(row: CatalogueRow): void {
    if (busy()) return;
    setBusy(true);
    setError(null);
    void controller.activate(row)
      .then((outcome) => runActivation(outcome, row))
      .catch((err: unknown) => { props.onOpenFailure(props.side, row, err); fail(err); })
      .finally(() => alive && setBusy(false));
  }

  function shareTarget(share: NetworkShare): OpenTarget {
    return { id: share.address, label: share.share, address: share.address };
  }

  /**
   * Open one exact share.
   *
   * No client-side mount arithmetic: `locations.open_smb_assist` resolves an
   * existing mount, asks the OS when there is none, and refuses with
   * `AmbiguousMount` — carrying core's own roots and labels — when there are
   * several. The wait runs off the workspace lock, so the refusal a dismissed
   * sign-in produces arrives here, not on the command.
   */
  function openShare(share: NetworkShare): void {
    if (busy()) return;
    setBusy(true);
    setError(null);
    void controller.openShare(share.host, share.share)
      .then((outcome) => {
        if (outcome.kind === "opened") props.onOpened(share.saved_nicknames.length ? undefined :
          { type: "smb", host: share.host, share: share.share, intent: "save" });
      })
      .catch((err: unknown) => {
        props.onOpenFailure(props.side, shareTarget(share), err);
        fail(err);
      })
      .finally(() => alive && setBusy(false));
  }

  async function copyAddress(address: string): Promise<void> {
    try {
      await writeClipboardText(address);
      if (alive) { closeMenu(); setNotice("Address copied."); }
    } catch (err) {
      fail(err);
    }
  }

  /** The one saved record behind a row, read fresh so its id is current. */
  async function savedRecord(row: CatalogueRow) {
    return readSavedRecord(row.saved_nicknames[0] ?? "", props.queryCore);
  }

  /** Save a server that is not saved yet, through the shared connect form. */
  function saveDraft(row: CatalogueRow): NetworkLocationDraft {
    if (row.protocol === "smb") return { type: "smb", intent: "save", host: row.host, share: row.share ?? "" };
    const parsed = addressDraft(row.address);
    return { ...parsed, host: row.host, intent: "save", addressInput: undefined };
  }

  function confirmForget(): void {
    const target = forgetTarget();
    if (target == null || busy()) return;
    setBusy(true);
    setError(null);
    void props.commandGateway.execute("connections.forget", { id: target.id })
      .then(async () => {
        if (!alive) return;
        setForgetTarget(null);
        setNotice(`Forgot "${target.nickname}".`);
        await reload();
        focusList();
      })
      .catch(fail)
      .finally(() => alive && setBusy(false));
  }

  function cancelForget(): void {
    const rowId = forgetTarget()?.rowId ?? null;
    setForgetTarget(null);
    focusRowById(rowId);
  }

  /** Connect, Edit, Forget and Save on the row itself (review 2026-11-19, NW6). */
  function savedActionItems(row: CatalogueRow): MenuItem[] {
    return catalogueRowActions(row).map((action): MenuItem => {
      if (action === "connect") {
        return { id: "connect", label: "Connect…", run: () => { setMenuId(null); activate(row); } };
      }
      if (action === "save") {
        return { id: "save", label: "Save…", run: () => { setMenuId(null); props.onNetworkLocation(saveDraft(row)); } };
      }
      if (action === "edit") {
        return { id: "edit", label: "Edit…", run: () => {
          setMenuId(null);
          void savedRecord(row).then((record) => props.onNetworkLocation(editLocationDraft(record))).catch(fail);
        } };
      }
      return { id: "forget", label: "Forget…", run: () => {
        setMenuId(null);
        void savedRecord(row).then((record) => {
          if (!alive) return;
          setForgetTarget({ id: record.id, nickname: record.nickname, rowId: row.id });
          queueMicrotask(() => forgetButton?.focus());
        }).catch(fail);
      } };
    });
  }

  function rowMenuItems(row: CatalogueRow): MenuItem[] {
    const items: MenuItem[] = [];
    if (row.saved_nicknames.length && props.onManageSaved) {
      items.push({ id: "manage", label: "Manage location", run: () => {
        setMenuId(null);
        props.onManageSaved?.(row.saved_nicknames[0]);
      } });
    }
    for (const service of groups()?.machines.get(row.host) ?? []) {
      if (service.id !== row.id && nearby().includes(row)) items.push({
        id: "service:" + service.id, label: catalogueTypeLabel(service) + " · " + service.address,
        run: () => { setMenuId(null); activate(service); },
      });
    }
    for (const mount of row.mounts) {
      items.push({ id: `open:${mount.location_id}`, label: `Open ${mount.label}`, run: () => {
        closeMenu();
        void controller.openMount(mount.location_id).then((outcome) => {
          if (outcome.kind === "opened") props.onOpened();
        }).catch((err: unknown) => { props.onOpenFailure(props.side, row, err); fail(err); });
      } });
      items.push({
        id: `disconnect:${mount.location_id}`,
        label: `Disconnect ${mount.label}`,
        disabled: !mount.disconnect_supported,
        reason: mount.disconnect_reason ?? undefined,
        run: () => {
          closeMenu();
          void props.commandGateway.execute("locations.disconnect", { id: mount.location_id })
            .then(() => props.onOpened()).catch(fail);
        },
      });
    }
    if (row.capabilities.browsable_server) {
      items.push({
        id: "browse",
        label: "Browse server",
        run: () => {
          closeMenu();
          void controller.browseServer(row.host).then(routeChanged).catch(fail);
        },
      });
    }
    // Connect leads; changing or removing the saved entry comes last.
    const own = savedActionItems(row);
    items.push(...own.filter((item) => item.id === "connect"));
    items.push({
      id: "details",
      label: "Details",
      run: () => { setMenuId(null); setDetailId(row.id); },
    });
    items.push({ id: "copy", label: "Copy address", run: () => void copyAddress(row.address) });
    items.push(...own.filter((item) => item.id !== "connect"));
    return items;
  }

  function shareMenuItems(share: NetworkShare): MenuItem[] {
    const items: MenuItem[] = share.mounts.map((mount) => ({
      id: `disconnect:${mount.location_id}`,
      label: "Disconnect",
      disabled: !mount.disconnect_supported,
      reason: mount.disconnect_reason ?? undefined,
      run: () => {
        closeMenu();
        void props.commandGateway.execute("locations.disconnect", { id: mount.location_id })
          .then(() => props.onOpened()).catch(fail);
      },
    }));
    if (share.saved_nicknames.length && props.onManageSaved) items.push({
      id: "manage", label: "Manage location", run: () => {
        setMenuId(null);
        props.onManageSaved?.(share.saved_nicknames[0]);
      },
    });
    if (!share.saved_nicknames.length) items.push({
      id: "save", label: "Save in Locations", run: () => {
        setMenuId(null);
        props.onNetworkLocation({ type: "smb", host: share.host, share: share.share, intent: "save" });
      },
    });
    items.push({ id: "copy", label: "Copy address", run: () => void copyAddress(share.address) });
    return items;
  }

  const cursorIds = (): string[] =>
    props.route.kind === "server"
      ? [...serverShares().map((share) => share.address), ...alternatives().map(row => row.id)]
      : rows().map((row) => row.id);

  /** Focus the cursor row, or the list itself when it has no rows. */
  function focusList(): void {
    const id = cursor() ?? cursorIds()[0] ?? null;
    if (id == null) { root?.focus(); return; }
    if (cursor() == null) setCursor(id);
    queueMicrotask(() => focusRowById(id));
  }

  /**
   * One list action, from a key pressed inside the list or handed over by
   * the shell while this pane is active (review 2026-11-19, NW3).
   */
  function runKeyAction(action: CatalogueKeyAction): void {
    if (action === "back") {
      if (props.route.kind === "server") props.onBack();
      return;
    }
    if (action === "activate") {
      const id = cursor() ?? cursorIds()[0] ?? null;
      if (props.route.kind === "server") {
        const share = serverShares().find((item) => item.address === id);
        if (share) openShare(share);
        const other = alternatives().find(row => row.id === id);
        if (other) activate(other);
      } else {
        const row = rows().find((item) => item.id === id);
        if (row) activate(row);
      }
      return;
    }
    const next = moveCatalogueKeyCursor(cursorIds(), cursor(), action);
    if (next == null) { root?.focus(); return; }
    setCursor(next);
    queueMicrotask(() => focusRowById(next));
    if (props.route.kind !== "server") void controller.setCursor(next).catch(fail);
  }

  onCleanup(registerCatalogueKeys(props.side, { run: runKeyAction, focus: focusList }));

  function onKeyDown(event: KeyboardEvent): void {
    if (event.target instanceof HTMLInputElement && (event.key !== "Escape" || event.target.value)) return;
    if (event.target instanceof HTMLButtonElement
      && event.target.classList.contains("catalogue__menu-trigger")
      && (event.key === "Enter" || event.key === " ")) {
      // Preserve the button's native click without forwarding a row action.
      event.stopPropagation();
      return;
    }
    if (event.target instanceof HTMLButtonElement && event.key === "Enter") {
      // Enter on a button presses that button; it never opens the cursor row.
      event.stopPropagation();
      return;
    }
    if (event.key === "Escape" && menuId() !== null) {
      event.preventDefault(); event.stopPropagation(); closeMenu(); return;
    }
    if (event.key === "Escape" && forgetTarget() != null) {
      event.preventDefault(); event.stopPropagation(); cancelForget(); return;
    }
    if (event.key === "Escape" && detailId() != null) {
      event.preventDefault(); event.stopPropagation(); setDetailId(null); return;
    }
    if (event.key === "Escape" && errorsOpen()) {
      event.preventDefault(); event.stopPropagation(); setErrorsOpen(false); return;
    }
    if (event.key === "Escape") {
      event.preventDefault(); event.stopPropagation(); props.onBack(); return;
    }
    const action = catalogueKeyAction(event);
    if (action != null) {
      event.preventDefault(); event.stopPropagation(); runKeyAction(action); return;
    }
    if (event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey)) {
      event.preventDefault(); event.stopPropagation();
      const id = cursor();
      if (id != null) openMenu(id);
    }
  }

  function RowMenu(menuProps: { id: string; service?: boolean; label: string; items: MenuItem[] }) {
    let trigger!: HTMLButtonElement;
    return (
      <>
        <button
          type="button"
          class="catalogue__menu-trigger"
          ref={trigger}
          data-testid={catalogueRowMenuTestId(menuProps.id)}
          aria-label={`Actions for ${menuProps.label}`}
          aria-haspopup="menu"
          aria-expanded={menuId() === menuProps.id}
          onClick={() => (menuId() === menuProps.id ? closeMenu() : openMenu(menuProps.id))}
        >
          <Show when={menuProps.service} fallback={<span aria-hidden="true">⋯</span>}>
            <NetworkIcon name="next" />
          </Show>
        </button>
        <Show when={menuId() === menuProps.id}>
          <ContextMenu
            anchor={{ x: trigger.getBoundingClientRect().left, y: trigger.getBoundingClientRect().bottom }}
            origin={trigger.closest<HTMLElement>("tr") ?? trigger}
            scope={{ name: menuProps.label, count: 1 }}
            scopeCaption={menuProps.label}
            entries={menuProps.items.map((item) => ({
              kind: "command" as const,
              id: item.id,
              title: item.label,
              shortcut: "",
              testId: `${catalogueRowMenuTestId(menuProps.id)}-${item.id}`,
              ...(item.disabled ? { disabledReason: item.reason ?? "Unavailable" } : {}),
            }))}
            onActivate={(id) => menuProps.items.find((item) => item.id === id)?.run()}
            onDismiss={() => setMenuId(null)}
          />
        </Show>
      </>
    );
  }

  function EndpointList(list: { items: CatalogueRow[]; nearby?: boolean; other?: boolean }) {
    return <table class="catalogue__table net-table">
      <colgroup><col /><col class="net-status-col" /><col class="net-action-col" /></colgroup>
      <thead class="visually-hidden"><tr>
        <th scope="col" class="catalogue__name-cell">Name</th>
        <th scope="col" class="catalogue__state">{list.nearby ? "Protocol" : "Status"}</th>
        <th scope="col" class="catalogue__actions">Actions</th>
      </tr></thead>
      <tbody><For each={list.items}>{row => {
        const name = () => list.other ? (row.capabilities.connect_supported ? "Connect with " : "") + catalogueTypeLabel(row)
          : list.nearby ? row.label.replace(/\s+-\s+(SSH|SMB\/CIFS|SFTP|SMB)$/i, "")
          : row.saved_nicknames[0] ?? row.label;
        const protocols = () => [...new Set((groups()?.machines.get(row.host || row.id) ?? [row]).map(catalogueTypeLabel))].join(" · ");
        const connected = () => row.mounts.length > 0;
        return <tr class="catalogue__row" classList={{ "catalogue__row--cursor": cursor() === row.id }}
          data-row-id={row.id} tabIndex={cursor() === row.id ? 0 : -1}
          aria-label={catalogueRowAriaLabel(row) + (list.nearby ? " · " + protocols() : "")}
          onFocus={() => {
            lastFocusedRowId = row.id;
            setCursor(row.id);
            setDetailId(unsupportedRowDetail(row) == null ? null : row.id);
          }}
          onClick={event => {
            if (!(event.target as Element).closest("button") && event.detail < 2) activate(row);
          }}
          onContextMenu={event => { event.preventDefault(); setCursor(row.id); openMenu(row.id); }}>
          <td class="catalogue__name-cell">
            <NetworkIcon name={list.nearby ? "server" : row.protocol === "smb" ? "share" : "terminal"} />
            <span class="catalogue__name-stack">
              <span class="catalogue__name" title={name()}>{name()}</span>
              <span class="catalogue__secondary" title={row.address}>{list.other && !row.capabilities.connect_supported ? unsupportedRowDetail(row)?.reason ?? row.address : list.other && row.protocol === "sftp" ? "Files over SSH" : list.nearby ? catalogueRowSecondary(row) : row.address}</span>
            </span>
          </td>
          <td class="catalogue__state" title={catalogueTypeScheme(row)} data-tone={catalogueRowState(row).tone}>
            <Show when={list.nearby} fallback={
              <span class="net-state">
                <Show when={connected()}><NetworkIcon name="ok" /></Show>
                {list.other ? "" : catalogueRowState(row).text}
              </span>
            }>
              <span class="net-protocols">{protocols()}<Show when={row.observation === "previously_seen"}> · Previously seen</Show></span>
            </Show>
          </td>
          <td class="catalogue__actions">
            <RowMenu service={list.nearby || list.other} id={row.id} label={row.label} items={rowMenuItems(row)} />
          </td>
        </tr>;
      }}</For></tbody>
    </table>;
  }

  function DiscoveryAction() {
    return <Show when={discoveryState().kind === "looking"} fallback={
      <button type="button" class="net-link" data-testid="catalogue-refresh" aria-label="Refresh"
        onClick={() => void controller.refreshDiscovery().then(reload).catch(fail)}>
        <NetworkIcon name="refresh" />Refresh
      </button>
    }>
      <button type="button" class="net-link" data-testid="catalogue-stop"
        onClick={() => void controller.stopDiscovery().then(reload).catch(fail)}>Stop search</button>
    </Show>;
  }

  return (
    <div
      class="pane__body catalogue net-panel"
      ref={root}
      data-testid={`catalogue-${props.side}`}
      data-route-kind={props.route.kind}
      tabIndex={-1}
      onKeyDown={onKeyDown}
    >
      <NetworkHeader side={props.side} title="Network" onPlaces={props.onPlaces} />
      <Show when={props.route.kind === "network"} fallback={
        <button type="button" class="net-link net-back" data-testid="catalogue-back" onClick={props.onBack}>
          <NetworkIcon name="back" /> Back
        </button>
      }>
        <div class="net-tools">
          {filterField()}
          <button type="button" class="net-primary" data-testid="catalogue-connect"
            onClick={() => connectAddress(filterText())}><NetworkIcon name="plus" /> Connect…</button>
        </div>
      </Show>
      <div class="net-scroll">
      {/* N03's host header block: who this server is, and the three controls
          that act on its share list, on one line. */}
      <Show when={props.route.kind === "server" ? props.route : null}>
        {(route) => (
          <section class="catalogue__host" data-testid="catalogue-host">
            <span class="catalogue__host-main">
              <NetworkIcon name="server" />
              <span class="catalogue__host-line">
                <span class="catalogue__host-name">{server()?.label ?? route().host}</span>
                <span class="catalogue__host-tag">{route().host}</span>
              </span>
            </span>
            <span class="catalogue__host-tools">
              <button
                type="button"
                class="net-link"
                data-testid="catalogue-share-refresh"
                aria-label="Refresh shares"
                title={shareView().retryReason ?? "Refresh shares"}
                disabled={!shareView().retryEnabled}
                onClick={() => {
                  const current = server();
                  if (current) void controller.browseShares(current).then(reload).catch(fail);
                }}
              >
                <NetworkIcon name="refresh" />
              </button>
              <button
                type="button"
                class="net-link"
                data-testid="catalogue-server-signin"
                disabled={signingIn()}
                onClick={() => void signInCurrentServer()}
              >
                {signingIn() ? "Signing in…" : "Sign in…"}
              </button>
              <button
                type="button"
                class="net-link"
                data-testid="catalogue-manual-share"
                onClick={() => props.onNetworkLocation({
                  type: "smb", host: route().host, share: "", intent: "connect", focusField: "share",
                })}
              >
                <NetworkIcon name="plus" /> Enter share name
              </button>
              {filterField()}
            </span>
          </section>
        )}
      </Show>

      {/* Discovery is a Network-route fact; a Server route shows only its own
          browse failure, so the two never stack into two attention bars. */}
      <Show when={props.route.kind === "network"}>
        <Show when={discoveryState().kind === "looking"}>
          <p class="catalogue__status" role="status">{discoveryState().text}</p>
        </Show>
        <Show when={discoveryState().kind === "partial"}>
          <div class="catalogue__notice catalogue__notice--attention" role="status">
            <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true"><path d={phosphorPaths.warning} /></svg>
            <span class="catalogue__notice-text">{discoveryState().text}</span>
            <button type="button" class="catalogue__link" data-testid="catalogue-partial-details"
              onClick={() => setErrorsOpen((open) => !open)}>Details</button>
            <button type="button" class="catalogue__tool" data-testid="catalogue-partial-retry"
              onClick={() => void controller.refreshDiscovery().then(reload).catch(fail)}>Retry</button>
          </div>
          <Show when={errorsOpen()}>
            <ul class="catalogue__details" aria-label="Discovery errors">
              <For each={discoveryState().errors}>
                {(entry) => <li>{entry.service_type}: {entry.reason}</li>}
              </For>
            </ul>
          </Show>
        </Show>
        <Show when={discoveryState().kind === "unavailable"}>
          <p class="catalogue__notice catalogue__notice--attention" role="status">
            {discoveryState().text} {discoveryState().detail}
          </p>
        </Show>
      </Show>
      <Show when={groups()?.truncated}>
        <p class="catalogue__status" role="status">
          Only retained results are searched. Enter an address to reach a server that is not listed.
        </p>
      </Show>
      <Show when={error()}>{(text) => <p class="catalogue__error" role="alert">{text()}</p>}</Show>
      <Show when={notice()}>{(text) => <p class="catalogue__status" role="status">{text()}</p>}</Show>

      <Show when={props.route.kind !== "server"} fallback={
        <Show when={props.route.kind === "server"}>
          <>
              <Show when={shareView().error}>
                {(text) => {
                  const promoteSignIn = () => prefersSignInAction(text());
                  return (
                    <div class="catalogue__notice catalogue__notice--attention" role="alert">
                      <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true"><path d={phosphorPaths.warning} /></svg>
                      <span>{text()}</span>
                      <button
                        type="button"
                        class="catalogue__tool"
                        classList={{ "catalogue__tool--primary": promoteSignIn() }}
                        data-testid="catalogue-error-signin"
                        disabled={signingIn()}
                        onClick={() => void signInCurrentServer()}
                      >
                        {signingIn() ? "Signing in…" : "Sign in…"}
                      </button>
                      <button
                        type="button"
                        class="catalogue__tool"
                        classList={{ "catalogue__tool--primary": !promoteSignIn() }}
                        data-testid="catalogue-share-retry"
                        onClick={() => { const current = server(); if (current) void controller.browseShares(current).then(reload).catch(fail); }}
                      >
                        Try again
                      </button>
                      <button type="button" class="catalogue__tool" data-testid="catalogue-error-manual-share"
                        onClick={() => props.onNetworkLocation({
                          type: "smb", host: serverHost() ?? "", share: "", intent: "connect", focusField: "share",
                        })}>
                        Enter share…
                      </button>
                    </div>
                  );
                }}
              </Show>
              <Show when={shareView().pending}>
                <p class="catalogue__status" role="status">Loading shares… Known shares remain available.</p>
              </Show>
              <Show when={shareView().incomplete}>
                <h3 class="catalogue__known-heading">Known shares</h3>
              </Show>
              <div class="net-group"><strong>Windows shares</strong>{serverShares().length}</div>
              <table class="catalogue__table catalogue__table--shares net-table">
                <colgroup><col /><col class="net-status-col" /><col class="net-action-col" /></colgroup>
                <thead class="visually-hidden">
                  <tr>
                    <th scope="col" class="catalogue__share-name">Share</th>
                    <th scope="col" class="catalogue__state">Status</th>
                    <th scope="col" class="catalogue__actions"><span class="visually-hidden">Actions</span></th>
                  </tr>
                </thead>
                <tbody>
                  <For each={serverShares()}>
                    {(share) => (
                      <tr
                        class="catalogue__row"
                        classList={{ "catalogue__row--cursor": cursor() === share.address }}
                        data-row-id={share.address}
                        data-share-address={share.address}
                        tabIndex={cursor() === share.address ? 0 : -1}
                        aria-label={shareRowAriaLabel(share)}
                        onFocus={() => { lastFocusedRowId = share.address; setCursor(share.address); }}
                        onClick={event => { if (event.detail < 2 && !(event.target as Element).closest("button")) openShare(share); }}
                        onContextMenu={(event) => { event.preventDefault(); setCursor(share.address); openMenu(share.address); }}
                      >
                        <td class="catalogue__share-name">
                          <NetworkIcon name="folder" />
                          <span class="catalogue__name-stack"><span class="catalogue__name">{share.share}</span>
                            <span class="catalogue__secondary">{share.address}</span></span>
                        </td>
                        <td class="catalogue__state" data-tone={shareRowState(share).tone}>
                          <span class="catalogue__state-inner">
                            <Show when={share.mounts.length}><NetworkIcon name="ok" /></Show>
                            {share.mounts.length ? shareRowState(share).text : "Open folder"}
                          </span>
                        </td>
                        <td class="catalogue__actions">
                          <RowMenu id={share.address} label={share.share} items={shareMenuItems(share)} />
                        </td>
                      </tr>
                    )}
                  </For>
                </tbody>
              </table>
              <Show when={serverShares().length === 0 && !shareView().pending}>
                <p class="catalogue__status" role="status">
                  {shareView().filtered
                    ? "No shares match this filter."
                    : shareView().emptySuccess
                      ? "This server shared no folders. Enter a share name to connect."
                      : "No known shares. Enter a share name to connect."}
                </p>
              </Show>
              {/* A complete listing counts shares; an incomplete one says the
                  rows are only the ones already known (N03 vs N22). */}
              <Show when={shareView().incomplete}>
                <p class="catalogue__status">
                  These are previously known locations, not a complete server listing.
                </p>
              </Show>
              <Show when={alternatives().length}>
                <div class="net-group"><strong>Other ways to connect</strong></div>
                <EndpointList items={alternatives()} other />
              </Show>
              <p class="catalogue__footer visually-hidden">
                {shareView().incomplete
                  ? `${serverShares().length} known ${serverShares().length === 1 ? "share" : "shares"} · Browse incomplete`
                  : `${serverShares().length} ${serverShares().length === 1 ? "share" : "shares"}`}
              </p>
          </>
        </Show>
      }>
        <Show when={addressOffer()}>{label => <div class="net-first net-address-offer">
          <div class="net-group"><strong>Address</strong></div>
          <button type="button" onClick={() => connectAddress(filterText(), true)}>
            <NetworkIcon name="net" /><span>{label()}</span><NetworkIcon name="next" />
          </button>
        </div>}</Show>
        <Show when={groups()}>
          <Show when={groups()?.saved.length}>
            <div class="net-group"><strong>Saved locations</strong>{groups()?.saved.length}
              <button type="button" class="net-link" onClick={() => props.onManageSaved?.()}>Manage</button>
            </div>
            <EndpointList items={groups()!.saved} />
          </Show>
          <Show when={groups()?.connected.length}>
            <div class="net-group"><strong>Connected this session</strong>{groups()?.connected.length}</div>
            <EndpointList items={groups()!.connected} />
          </Show>
          <Show when={rows().length === 0 && !filterText().trim()} fallback={
            <>
              <div class="net-group"><strong>Nearby servers</strong>{nearby().length}<DiscoveryAction /></div>
              <EndpointList items={nearby()} nearby />
              <Show when={!nearby().length && discoveryState().kind !== "looking" && !addressOffer() && (!filterText() || !rows().length)}>
                <p class="catalogue__status">{filterText() ? "No locations match this filter." : "No servers found nearby."}</p>
              </Show>
            </>
          }>
            <section class="net-first" data-testid="catalogue-empty">
              <h2>Open a network folder</h2>
              <p>{discovery()?.status.state === "complete" ? "No servers found nearby. Try again or paste an address above." : "Choose a server nearby or paste an address above."}</p>
              <Show when={discoveryState().kind === "looking"} fallback={
                <button type="button" data-testid="catalogue-refresh"
                  onClick={() => void controller.refreshDiscovery().then(reload).catch(fail)}>
                  <NetworkIcon name="net" /><span>Find nearby servers<small>Look for file servers on this network</small></span><NetworkIcon name="next" />
                </button>}>
                <DiscoveryAction />
              </Show>
              <button type="button" onClick={() => props.onNetworkLocation({ type: "smb", host: "", share: "", intent: "connect" })}>
                <NetworkIcon name="share" /><span>I have a shared folder address<small>{String.raw`\\server\share`}</small></span><NetworkIcon name="next" />
              </button>
              <button type="button" onClick={() => connectAddress("")}>
                <NetworkIcon name="terminal" /><span>I use a server address<small>SFTP, WebDAV, FTPS or FTP</small></span><NetworkIcon name="next" />
              </button>
            </section>
          </Show>
          <Show when={filterText()}>
            <button type="button" class="net-link" data-testid="catalogue-clear-filter" onClick={() => { root?.focus(); commitFilter(""); }}>Clear filter</button>
          </Show>
        </Show>
      </Show>
        <Show when={detailRow()}>
          {(row) => (
            <section class="catalogue__detail" data-testid="catalogue-detail" aria-label={`${row().label} details`}>
              <h3 class="catalogue__detail-title">
                {unsupportedRowDetail(row())?.title ?? row().label}
              </h3>
              <p class="catalogue__detail-label">Endpoint</p>
              <p class="catalogue__detail-address">{row().address}</p>
              <Show when={unsupportedRowDetail(row())?.reason ?? row().capabilities.reason}>
                {(reason) => <p class="catalogue__detail-reason">{reason()}</p>}
              </Show>
              <button type="button" class="catalogue__tool catalogue__tool--primary" data-testid="catalogue-copy-address"
                onClick={() => void copyAddress(row().address)}>
                <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
                  <path d={phosphorPaths.copy} />
                </svg>
                Copy address
              </button>
            </section>
          )}
        </Show>

        <Show when={forgetTarget()}>
          {(target) => (
            <section class="catalogue__detail" role="alertdialog" data-testid="catalogue-forget"
              aria-label={`Forget ${target().nickname}`}>
              <h3 class="catalogue__detail-title">Forget "{target().nickname}"?</h3>
              <p class="catalogue__detail-reason">
                Only the saved entry is removed. Files on the server and an open connection are not touched.
              </p>
              <div class="catalogue__empty-actions">
                <button type="button" ref={forgetButton} class="catalogue__tool catalogue__tool--primary"
                  data-testid="catalogue-forget-confirm" disabled={busy()} onClick={confirmForget}>Forget</button>
                <button type="button" class="catalogue__tool" data-testid="catalogue-forget-cancel"
                  onClick={cancelForget}>Cancel</button>
              </div>
            </section>
          )}
        </Show>

      </div>
      <NetworkFooter side={props.side} count={props.route.kind === "network" ? catalogueFooter() : undefined} />
      <Show when={busy()}>
        <p class="catalogue__status" role="status">Working…</p>
      </Show>
    </div>
  );
}
