import { writeClipboardText } from "../clipboard/text";
import { transportDraft } from "./savedLocationDrafts";
import { displayPath } from "../nativePath";
import { createEffect, createMemo, createResource, createSignal, For, on, onCleanup, onMount, Show } from "solid-js";
import { query } from "../api";
import { recordedHealthLabel } from "./favoriteObservations";
import { coreCommands, execute } from "../coreCommandGateway";
import { CoreError } from "../coreError";
import { onFavoritesInvalidated, onProjectPlacesChanged } from "../events";
import type { FavoriteMutationResult, FavoriteRecord, FolderOutlineSection, FolderSearchPairRow, FolderSearchRow, FolderCompletionWindow, FolderDestinationInput, FolderFavoriteDraft, FolderOpenContext, FolderOpenMode, FolderSearchSource, FolderSearchWindow, HotlistWindow, PairSide, PaneSide, PlaceAvailability, ResolvedFolderDestination, TransferOperation } from "../generated/api";
import { phosphorPaths } from "../icons/phosphor";
import { AddNetworkLocationOverlay } from "./AddNetworkLocationOverlay";
import type { NetworkLocationDraft } from "./addNetworkLocation";
import { FavoritesManagerOverlay } from "./FavoritesManagerOverlay";
import type { FavoriteDraft } from "./favoritesManager";
import { closeShellDialog, restoreDialogFocus } from "./dialog";
import { trapTabFocus } from "./focusTrap";
import { FolderPickerController, WINDOW, folderViews, isSuggestion, outlineOf, pickerItems, sectionAt, suggestionsVisible, type FolderPickerState } from "./folderPicker";
import { FolderLine, Glyph, GroupLine, PairLine } from "./PickerRows";
import { aliasErrorText } from "./aliasPath";
import { captureFolderContext, showProjectPlacesFile } from "./hotlist";
import type { FavoriteRelocationHandoff } from "./favoriteRelocation";
import type { FolderOpenResult } from "../generated/api";
import { pickerViewKeys } from "./pickerHint";
import { loadFolderConnectionOptions } from "./folderConnectionOptions";
import { loadPaletteCommands, paletteKeyIndex, palettePageStep } from "./palette";
import { pickerDestination, pickerFileSource } from "./pickerTransfer";
import { loadPickerBindings, PickerTransferKeys } from "./pickerBindings";
import { placeFeedback, type PlaceFeedbackModel } from "./placeFeedback";
import { PlaceOutcome } from "./PlaceFeedbackView";
import { bothPanesFailure, GROUP_TAB_LIMIT, groupOpenLabel, loadPlaceAvailability, PAIR_MENU_ACTIONS, pairDestinations, paneName, presetSummary, unavailableReason, availabilityNote, type PairOptions } from "./places";
import { chordFromEvent } from "../keys/chord";
import { isTextEntryKey } from "../keys/textInput";
import { DynamicTargetDetail } from "./DynamicTargetDetail";
import { detailDestination, dynamicError, resolvedDestination } from "./dynamicTarget";
import { NamePrompt } from "../keys/NamePromptDialog";
import { ProjectPlacesNotice, ProjectRootDetails } from "./projectPlaces";
import "../styles/favorites.css";

export interface HotlistOverlayProps {
  onRegistryChange?: () => void;
  /** Changes when the shell refreshes its registry after a keymap edit. */
  keymapRevision?: unknown;
  pane?: PaneSide;
  capture?: Promise<FolderOpenContext>;
  initialManage?: boolean;
  initialFeedback?: FavoriteMutationResult;
  initialAdd?: boolean;
  initialMode?: FolderOpenMode;
  initialSource?: FolderSearchSource;
  initialRelocation?: FavoriteRelocationHandoff;
  /** Refresh the opened pane without closing persisted feedback in this picker. */
  onRelocationOpen?: (result: FolderOpenResult) => void;
  onConfirm: (transferPane?: PaneSide) => void;
  onCancel: () => void;
  onLocations?: (pane: PaneSide) => void;
  /** "Why suggested?": closes the picker and opens the suggestion settings. */
  onSuggestionSettings?: () => void;
  onOpenQueue?: (job?: number) => void;
}
const EMPTY: FolderPickerState = { text: "", source: "favorites", page: null, selectedId: null, position: null, moves: 0, selectionMissing: false, loading: true, opening: false, error: null, refusal: null, progress: null };
export function HotlistOverlay(props: HotlistOverlayProps) {
  const [liveBindings] = createResource(() => props.keymapRevision ?? 0, () => loadPickerBindings().catch(() => undefined));
  const transferKeys = new PickerTransferKeys();
  const [initialContext] = createResource(() => props.capture ?? captureFolderContext(props.pane));
  const [state, setState] = createSignal(EMPTY);
  const context = () => state().context ?? initialContext();
  const [text, setText] = createSignal("");
  const [path, setPath] = createSignal<ResolvedFolderDestination | null>(null);
  const [pathError, setPathError] = createSignal<string | null>(null);
  const [completion, setCompletion] = createSignal<FolderCompletionWindow | null>(null);
  const [pathIndex, setPathIndex] = createSignal(-1);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [saving, setSaving] = createSignal(false);
  const [feedback, setFeedback] = createSignal<FavoriteMutationResult | null>(props.initialFeedback ?? null);
  const [pendingFavorite, setPendingFavorite] = createSignal<FavoriteRecord | null>(null);
  const [remoteDraft, setRemoteDraft] = createSignal<FolderFavoriteDraft | null>(null);
  const [unsavedFavorite, setUnsavedFavorite] = createSignal<Partial<FavoriteDraft> | null>(null);
  const [currentDraft, setCurrentDraft] = createSignal<FolderFavoriteDraft | null>(null);
  const [currentError, setCurrentError] = createSignal<string | null>(null);
  const [store, setStore] = createSignal<HotlistWindow | null>(null);
  const [reconnect, setReconnect] = createSignal<{ draft: NetworkLocationDraft; attempt: number } | null>(null);
  const [manager, setManager] = createSignal<{ id?: string; draft?: Partial<FavoriteDraft>; focusName?: boolean } | null>(props.initialManage ? {} : null);
  /** Opened straight into the manager (Manage Favorites): closing it closes the picker too. */
  let managerOnly = !!props.initialManage;
  /** The favorite a Remove confirmation is asking about (UX-17, FV5). */
  const [removing, setRemoving] = createSignal<{ id: string; name: string } | null>(null);
  const [menu, setMenu] = createSignal<"open" | "add" | false>(false);
  const [transferPending, setTransferPending] = createSignal(false);
  const [transferOpen, setTransferOpen] = createSignal(false);
  let transferOwner: number | undefined;
  const [transferReason, setTransferReason] = createSignal<string | null>("Checking selection and destination…");
  let transferRead = 0, outdatedReads = 0;
  /** The live argument-free bindings of `hotlist.go`. A chord that carries a favorite is not one. */
  const [shortcuts] = createResource(() => props.keymapRevision ?? 0, () => loadPaletteCommands("hotlist.go")
    .then(pickerViewKeys).catch(() => [])); // Optional: without it there is no hint and no view key.
  const [failure, setFailure] = createSignal<PlaceFeedbackModel | null>(null);
  const [availability, setAvailability] = createSignal<PlaceAvailability | null>(null);
  // The core suggestions observation decides whether any Suggested UI exists at all.
  const [suggestions, setSuggestions] = createSignal(false);
  const [suggestionNotice, setSuggestionNotice] = createSignal<string | null>(null);
  const [recentNotice, setRecentNotice] = createSignal<string | null>(null);
  const [rowError, setRowError] = createSignal<{ id: string; message: string } | null>(null);
  const completionIntent = "favorite-complete-" + crypto.randomUUID();
  let completionIssued = false, pathRead = 0, confirmed = false, alive = true, composing = false;
  let controller: FolderPickerController | undefined;
  let showFileAbort: AbortController | undefined;
  let dialog: HTMLDialogElement | undefined, search: HTMLInputElement | undefined;
  let menuElement: HTMLDivElement | undefined, footer: HTMLElement | undefined;
  let results: HTMLDivElement | undefined, list: HTMLUListElement | undefined;
  let relocationElement: HTMLDivElement | undefined, removeElement: HTMLDivElement | undefined, truncationElement: HTMLDivElement | undefined;
  let relocationMutation: FavoriteMutationResult | undefined;
  let relocationOpenKey: string | undefined;
  let currentRead = 0;
  let acceptedChild: ResolvedFolderDestination | null = null;
  let focusedSide: PairSide = "left";
  createEffect(on(() => state().selectedId, () => { focusedSide = "left"; }));

  const entry = () => state().page?.text === text() ? state().page?.entry : null;
  const explicit = () => entry()?.kind === "path" || entry()?.kind === "alias";
  const unresolvedAlias = () => { const e = entry(); return e?.kind === "alias" && e.outcome.kind === "error" && e.outcome.error.kind === "dynamic_target" ? e.outcome.error : null; };
  const aliasDynamic = () => { const error = unresolvedAlias(); return state().aliasObservation ?? (state().aliasDetail?.resolution?.canonical_template ? { template: state().aliasDetail!.resolution!.canonical_template!, class: state().aliasDetail!.resolution!.class ?? "file_system" } : error?.error.kind === "needs_resolution" ? { template: error.error.template, class: "file_system" as const } : null); };
  const aliasCompletions = () => { const observation = entry(); return observation?.kind === "alias" ? observation.completions : null; };
  const completionCount = () => aliasCompletions()?.rows?.length ?? completion()?.rows.length ?? 0;
  const selectedRow = () => { state(); return controller?.selected() ?? null; };
  const items = createMemo(() => pickerItems(state().page));
  /** The folded group under the highlight, if it is on a heading. */
  const selectedHeading = () => { state(); const item = explicit() ? null : controller?.selectedItem(); return item?.kind === "heading" ? item.section : null; };
  const typed = () => text().trim().length > 0;
  const groups = () => state().source === "favorites" && !typed() && state().page ? outlineOf(state().page!).sections.filter(section => section.kind === "group") : [];
  const projectStatus = () => state().page?.project?.status;
  const views = () => folderViews(state().source === "project" || projectStatus() === "active" || projectStatus() === "invalid", state().source === "suggested" || suggestions());
  const nextView = () => { const all = views(); return all[(all.findIndex(view => view.id === state().source) + 1) % all.length]!; };
  function showView(source: FolderSearchSource) { setMenu(false); void controller?.search(text(), source); search?.focus(); }
  const selectedDestination = () => pathIndex() < 0 ? path() : completion()?.rows[pathIndex()]?.destination ?? null;
  const existingTabs = () => explicit() ? selectedDestination()?.alias?.existing_tabs ?? [] : selectedRow()?.existing_tabs ?? [];
  const optionId = (id: string) => "folder-option-" + encodeURIComponent(id);
  const selectedOption = () => explicit()
    ? (pathIndex() >= 0 ? optionId("complete-" + pathIndex()) : path() ? optionId("path") : undefined)
    : items().some(item => item.id === state().selectedId) ? optionId(state().selectedId!) : undefined; // Scrolled out of the loaded part.
  const options = () => [...results?.querySelectorAll<HTMLElement>('[role="option"]') ?? []];
  /** Scroll the highlighted row into the result list's view. */
  function revealSelected() {
    const row = options().find(option => option.getAttribute("aria-selected") === "true");
    if (!row) return;
    if (explicit() ? row === options()[0] : (state().position ?? 0) <= 1) results!.scrollTop = 0; // Also show what is above the first row.
    row.scrollIntoView?.({ block: "nearest" });
  }
  // Keyed, so a background refresh of the same list never undoes the user's own scrolling.
  // A failed open is part of the key: its message takes room.
  const revealKey = createMemo(() => { const page = state().page; return [explicit() ? selectedOption() : state().selectedId, page?.text, page?.source, state().error, state().moves].join("\n"); });
  createEffect(on(revealKey, revealSelected));
  /** Keep the part of the list on screen loaded. */
  function onScroll() {
    const line = list?.querySelector<HTMLElement>(".favorites-picker__line")?.offsetHeight;
    if (!line || !results || !list || explicit()) return;
    const first = Math.floor((results.scrollTop - list.offsetTop) / line);
    controller?.show(first, first + Math.ceil(results.clientHeight / line));
  }
  // A list read again starts around the highlight, which can be far from what is on screen.
  // A memo, so only the end of a load counts: any other change, such as a failed scroll load, must not ask again.
  const loading = createMemo(() => state().loading);
  createEffect(on(loading, loading => { if (!loading) queueMicrotask(() => { if (alive) onScroll(); }); }));
  const busy = () => !!state().creationPrompt || !!state().relocation?.visible || !!state().relocation?.submitting || state().opening || saving() || transferPending() || transferOpen();
  // Buttons here disable themselves while their action runs, which drops
  // focus to the page body; hand it back to the search field when the action
  // settles, unless something inside the dialog already took it (FV1).
  createEffect(on(busy, (now, before) => {
    if (before && !now) queueMicrotask(() => { if (alive) restoreDialogFocus(dialog, () => search); });
  }));
  const relocationCandidate = () => { const observation = state().relocation?.observation; return observation?.status === "offered" ? observation.candidate : undefined; };
  const relocationPane = () => ["other", "other_new_tab"].includes(state().relocation?.mode ?? "current") ? context()?.other.pane : context()?.source.pane;
  createEffect(() => {
    const receipt = state().relocation?.mutation;
    if (receipt && receipt !== relocationMutation) { relocationMutation = receipt; setFeedback(receipt); }
  });
  createEffect(() => {
    const open = state().relocation?.open;
    if (!open || open.status === "pending") return;
    const key = open.intent + ":" + open.status;
    if (key !== relocationOpenKey) { relocationOpenKey = key; props.onRelocationOpen?.(open); }
  });
  createEffect(on(() => [state().relocation?.visible, state().relocation?.submitting, state().relocation?.result?.status] as const, ([visible, submitting, result]) => {
    queueMicrotask(() => {
      if (!alive || !dialog?.open) return;
      if (visible && !submitting) relocationElement?.querySelector<HTMLButtonElement>("button:not([disabled])")?.focus();
      else if (!visible && result) {
        const undo = dialog.querySelector<HTMLButtonElement>('[data-testid="favorite-undo"]');
        if (undo && !undo.disabled) undo.focus();
        else document.getElementById(selectedOption() ?? "")?.focus();
      }
    });
  }));
  const bindings = () => liveBindings() ?? state().page?.bindings;
  const selectedPair = () => { state(); return explicit() ? null : controller?.selectedPair() ?? null; };
  const detailedRefusal = () => {
    const refusal = state().refusal;
    if (!refusal) return false;
    const details = explicit() ? [state().aliasDetail] : selectedPair() ? [state().details?.left, state().details?.right] : [state().details?.folder];
    const cause = dynamicError(refusal);
    if (cause) return details.some(detail => dynamicError(detail?.error) === cause);
    const pair = typeof refusal.kind === "object" && "PairSideInvalid" in refusal.kind ? refusal.kind.PairSideInvalid : null;
    return !!pair?.dynamic_errors?.length && pair.sides.every(side => pair.dynamic_errors!.some(failure => failure.side === side
      && dynamicError(state().details?.[side]?.error) === failure.error));
  };
  const projectRowFailure = () => state().failedRowId && state().page?.rows.some(row => row.id === state().failedRowId && row.project);
  const bannerError = () => actionError() ?? pathError() ?? (detailedRefusal() || projectRowFailure() ? null : state().error);
  const canOpen = () => !busy() && !state().loading && !!context() && (explicit() ? !!selectedDestination() : !!controller?.selectedItem());
  const addReason = () => unavailableReason(availability()?.add_both_panes);
  // Unloaded parts of the list keep their height, so the scrollbar shows the whole view.
  /** The heading of the group that starts above the loaded part. */
  const above = () => { const first = items()[0], section = first && first.kind !== "heading" ? sectionAt(state().page, state().page!.offset) : null; return section?.kind === "group" ? section : null; };
  const before = () => Math.max(0, (state().page?.offset ?? 0) - (above() ? 1 : 0));
  const after = () => state().page ? Math.max(0, outlineOf(state().page!).total - state().page!.offset - items().length) : 0;

  function transferTarget(): FolderDestinationInput | null {
    const page = state().page, row = selectedRow();
    if (explicit()) {
      const target = selectedDestination()?.target;
      const alias = selectedDestination()?.alias;
      return alias?.dynamic_resolution ? { kind: "path", text: alias.text, dynamic_resolution: alias.dynamic_resolution } : target ? { kind: "target", source: state().source, target } : null;
    }
    if (row?.dynamic) {
      const destination = resolvedDestination(state().details?.folder?.resolution);
      return destination ? { kind: "target", target: destination.target, source: state().source } : null;
    }
    if (row?.project && !row.favorite_id) return null;
    // The same query the list was read with: without the pane, the core ranks for the active one.
    return page && row ? { kind: "search_result", id: row.id, revision: page.revision,
      query: { text: page.text, source: page.source, mode: "browse", offset: page.offset, len: WINDOW, outline: true, alias_len: 20, context: context()?.source } } : null;
  }
  /** Background work, such as a folder becoming recent, outdates the shown list. Reload it
   *  around the same row: the check then runs again. Gives up after a few tries in a row. */
  function reloadOutdated(error: unknown): boolean {
    if (!(error instanceof CoreError) || error.api.kind !== "FolderTargetStale" || explicit() || outdatedReads >= 3) return false;
    outdatedReads += 1;
    void controller?.refresh(undefined, true);
    return true;
  }
  createEffect(() => {
    const captured = context(), target = transferTarget(), loading = state().loading;
    const read = ++transferRead;
    setTransferReason("Checking selection and destination…");
    if (selectedPair()) { setTransferReason("Copy and Move need one folder; a pair has two."); return; }
    if (selectedHeading()) { setTransferReason("Copy and Move need one folder; this is a group."); return; }
    if (selectedRow()?.project && !selectedRow()?.favorite_id) { setTransferReason("Project places are for navigation. Choose a favorite or folder path to copy or move."); return; }
    if (!captured || !target || loading) return;
    const current = () => alive && read === transferRead;
    void coreCommands.capture(async () => {
      if (!current()) return;
      await pickerDestination(query, target, read, selectedDestination()?.alias ?? undefined);
      if (!current()) return;
      const source = await pickerFileSource(query, captured);
      if (!current()) return;
      // The same bounded, cache-only export rules used by recorded capture:
      // no provider probes and no retained source paths in the picker.
      const exported = await query({ ExportFiles: { ...source, require_native: false } });
      if (typeof exported === "string" || !("FileExport" in exported) || !exported.FileExport.entries.length)
        throw new Error("There is nothing to copy or move in the invoking pane.");
    }).then(() => { if (current()) { outdatedReads = 0; setTransferReason(null); } },
      error => { if (current() && !reloadOutdated(error)) setTransferReason(String(error)); });
  });

  async function transferHere(operation: TransferOperation) {
    const captured = context(), target = transferTarget();
    const transferAlias = selectedDestination()?.alias ?? undefined;
    if (busy() || state().loading || transferReason() || !captured || !target) return;
    setTransferPending(true); setActionError(null);
    const read = ++transferRead;
    try {
      // openRecorded queues synchronously: later selection commands cannot pass it.
      const opened = await coreCommands.transfers.openRecorded(async readCore => {
        const source = await pickerFileSource(readCore, captured);
        const resolvedText = await pickerDestination(readCore, target, read, transferAlias);
        const destination = transferAlias?.text ?? resolvedText;
        return readCore({ PrepareRecordedTransfer: { operation, destination, source: { kind: "pane", source } } });
      }, () => alive && !!dialog?.open, {
        cancelled: () => { transferOwner = undefined; if (alive) { setTransferOpen(false); search?.focus(); } },
        accepted: () => { transferOwner = undefined; if (alive) { setTransferOpen(false); confirmed = true; transferConfirmedPane = captured.source.pane; close(); } },
      }, () => transferAlias);
      if (alive && opened) { transferOwner = coreCommands.transfers.state()?.owner; setTransferOpen(transferOwner !== undefined); }
      else if (alive && dialog?.open) setActionError("Another transfer request is already opening or open.");
    } catch (error) { if (alive) setActionError(reloadOutdated(error) ? "The folder list has just changed. Try again." : String(error)); }
    finally { if (alive) setTransferPending(false); }
  }
  let transferConfirmedPane: PaneSide | undefined;

  createEffect(() => {
    const captured = context();
    if (!captured || controller) return;
    controller = new FolderPickerController(captured, setState);
    void controller.search("", props.initialSource ?? "favorites").then(async () => {
      if (props.initialRelocation) await controller?.adoptRelocation(props.initialRelocation.result, true, props.initialRelocation.args.mode ?? "current");
    }); position(); queueMicrotask(() => search?.focus());
    void refreshCurrent(); void refreshSuggestions();
    if (props.initialAdd) void addCurrent();
  });
  createEffect(on(() => state().context, captured => { if (captured) void refreshCurrent(); }));
  function position() {
    if (!dialog) return;
    const pane = context()?.source.pane ?? props.pane;
    const anchor = pane ? document.querySelector('[data-testid="pane-' + pane + '-breadcrumbs"]') : null;
    const rect = anchor?.getBoundingClientRect(), bounds = dialog.getBoundingClientRect();
    if (rect && window.innerHeight - rect.bottom > Math.min(bounds.height, 240)) {
      dialog.style.margin = "0";
      dialog.style.left = Math.max(8, Math.min(rect.left, window.innerWidth - bounds.width - 8)) + "px";
      dialog.style.top = Math.max(8, Math.min(rect.bottom + 4, window.innerHeight - bounds.height - 8)) + "px";
    } else { dialog.style.margin = "auto"; dialog.style.left = ""; dialog.style.top = ""; }
    if (menu() && menuElement) {
      // The shell clips descendants. Measure the space above the footer,
      // rather than letting a short picker use half the entire viewport.
      const top = Math.max(0, dialog.getBoundingClientRect().top + dialog.clientTop);
      const bottom = Math.min(window.innerHeight, menuElement.getBoundingClientRect().bottom);
      menuElement.style.setProperty("--favorites-menu-available-height", Math.max(0, bottom - top) + "px");
    }
  }
  createEffect(() => { if (menu()) queueMicrotask(position); });
  onMount(() => {
    dialog?.showModal(); search?.focus(); position();
    window.addEventListener("resize", position);
    const observer = new ResizeObserver(position);
    let unlisten: (() => void) | undefined;
    let unlistenProject: (() => void) | undefined;
    void onFavoritesInvalidated(() => { void controller?.refresh(undefined, true); void refreshCurrent(); })
      .then(stop => { if (alive) unlisten = stop; else stop(); }).catch(() => {});
    void onProjectPlacesChanged(pane => { if (pane === context()?.source.pane) void controller?.refresh(); })
      .then(stop => { if (alive) unlistenProject = stop; else stop(); }).catch(() => {});
    if (dialog) observer.observe(dialog);
    if (footer) observer.observe(footer);
    onCleanup(() => { unlisten?.(); unlistenProject?.(); observer.disconnect(); window.removeEventListener("resize", position); });
  });
  onCleanup(() => {
    alive = false; pathRead += 1; controller?.dispose(); showFileAbort?.abort();
    if (transferOwner !== undefined) coreCommands.transfers.dismiss(transferOwner);
    if (completionIssued) void execute("folders.cancel", { intent: completionIntent }).catch(() => {});
  });
  function close() { closeShellDialog(dialog); }
  /** Esc goes back one step: the actions menu, then the typed text, then the picker. */
  function stepBack() {
    if (menu()) { setMenu(false); search?.focus(); }
    else if (text() && !state().opening) { void input(""); search?.focus(); }
    else close();
  }
  function onClose() { controller?.dispose(); if (confirmed) props.onConfirm(transferConfirmedPane); else props.onCancel(); }
  async function refreshSuggestions() {
    try {
      const result = await query({ FolderSuggestions: { offset: 0, len: 1 } });
      if (!alive || !("FolderSuggestions" in result)) return;
      const visible = suggestionsVisible(result.FolderSuggestions.status, Number(result.FolderSuggestions.total));
      setSuggestions(visible);
      if (!visible && state().source === "suggested") void controller?.search(text(), "favorites", true);
    } catch { if (alive) setSuggestions(false); } // No observation: show no Suggested UI.
  }
  function whySuggested() {
    close(); props.onSuggestionSettings?.();
  }
  function openRowMenu() {
    if (!controller?.selectedItem() || busy() || !context()) return;
    setMenu("open");
    queueMicrotask(() => menuElement?.querySelector<HTMLButtonElement>("button:not([disabled])")?.focus());
  }
  async function forgetSelected(exclude: boolean) {
    const row = controller?.selected();
    if (!row || !isSuggestion(row) || busy() || !controller) return;
    setMenu(false); setRowError(null); setSuggestionNotice(null); setSaving(true);
    try {
      const outcome = await controller.forgetSuggestion(row, exclude);
      if (!alive) return;
      setSuggestionNotice(outcome === "forgotten_and_excluded_purge_pending"
        ? "Matching suggestions are hidden and will be removed at the next save."
        : outcome === "not_present" ? row.name + " is no longer suggested."
        : exclude ? row.name + " will not be suggested again." : "Forgot suggestion " + row.name + ".");
      await refreshSuggestions();
    } catch (error) {
      if (alive) setRowError({ id: row.id, message: error instanceof Error ? error.message : String(error) });
    } finally { if (alive) { setSaving(false); search?.focus(); } }
  }
  async function saveSelected() {
    const row = controller?.selected();
    if (!row || row.favorite_id || row.project || busy()) return;
    setMenu(false); setRowError(null); setSuggestionNotice(null); setSaving(true);
    try {
      const record: FavoriteRecord = { id: "", name: row.name, target: row.target };
      const result = await execute("hotlist.add", { record, expected_revision: state().page?.store_revision });
      if (!result || !("FavoriteMutation" in result)) throw new Error("expected a persisted favorite result");
      if (!alive) return;
      setFeedback(result.FavoriteMutation);
      // The row takes the favorite's ID, except an open tab, which keeps its own.
      await controller?.refresh(state().source === "open_tabs" ? undefined : result.FavoriteMutation.record_id ?? undefined); await refreshCurrent(); await refreshSuggestions();
    } catch (error) {
      if (alive) setRowError({ id: row.id, message: error instanceof Error ? error.message : String(error) });
    } finally { if (alive) { setSaving(false); search?.focus(); } }
  }
  async function addProjectFavorite() {
    const row = selectedRow(), captured = context();
    if (!row?.project || row.favorite_id || !captured || busy()) return;
    setMenu(false); setRowError(null); setSaving(true);
    try {
      const result = await execute("hotlist.project_add_favorite", { context: captured.source, id: row.id });
      if (!result || !("FavoriteMutation" in result)) throw new Error("expected a persisted favorite result");
      if (!alive) return;
      setFeedback(result.FavoriteMutation);
      await controller?.refresh(result.FavoriteMutation.record_id ?? undefined); await refreshCurrent();
    } catch (error) { if (alive) setRowError({ id: row.id, message: error instanceof Error ? error.message : String(error) }); }
    finally { if (alive) { setSaving(false); search?.focus(); } }
  }
  async function showProjectFile() {
    const captured = context(); if (!captured || busy()) return;
    const abort = new AbortController(); showFileAbort = abort;
    setActionError(null); setSaving(true);
    try { await showProjectPlacesFile(captured.source, abort.signal); if (alive && dialog?.open) { confirmed = true; close(); } }
    catch (error) { if (alive) setActionError(error instanceof Error ? error.message : String(error)); }
    finally { showFileAbort = undefined; if (alive) setSaving(false); }
  }
  async function refreshCurrent() {
    const read = ++currentRead;
    const captured = context(); if (!captured) return;
    const current = () => alive && read === currentRead && context() === captured;
    try {
      const result = await query({ Hotlist: { len: 0, offset: 0 } });
      if (current() && "Hotlist" in result) setStore(result.Hotlist);
    } catch (error) { if (current()) setCurrentError(String(error)); }
    try {
      const result = await query({ FolderFavoriteDraft: { source: captured.source } });
      if (current() && "FolderFavoriteDraft" in result) { setCurrentDraft(result.FolderFavoriteDraft); setCurrentError(null); }
    } catch (error) {
      if (current()) { setCurrentDraft(null); setCurrentError(error instanceof Error ? error.message : String(error)); }
    }
    try { const places = await loadPlaceAvailability(); if (current()) setAvailability(places); }
    catch { if (current()) setAvailability(null); } // Core stays the validator when the cache-only read is unavailable.
  }

  async function input(value: string, child: ResolvedFolderDestination | null = null) {
    acceptedChild = child;
    setText(value); setPath(null); setPathError(null); setCompletion(null); setPathIndex(-1);
    ++pathRead;
    if (completionIssued) { completionIssued = false; void execute("folders.cancel", { intent: completionIntent }).catch(() => {}); }
    if (controller) await controller.search(value, state().source);
  }
  createEffect(on(() => state().page, page => {
    if (page && state().aliasChanged) setText(page.text);
    if (page && page.text === text()) void previewEntry(page);
  }));
  async function previewEntry(page: FolderSearchWindow) {
    const value = page.text, observation = page.entry, read = ++pathRead, captured = context();
    setPath(null); setPathError(null); setCompletion(null); setPathIndex(-1);
    if (!captured || !controller) return;
    if (observation?.kind === "alias") {
      if (state().aliasChanged) {
        const outcome = observation.outcome;
        acceptedChild = outcome.kind === "resolved" ? { alias: outcome.resolution, target: outcome.resolution.target, path: outcome.resolution.display, source: page.source } : null;
      }
      if (acceptedChild?.alias?.text === value) setPath(acceptedChild);
      else if (observation.outcome.kind === "resolved") {
        const alias = observation.outcome.resolution;
        setPath({ alias, target: alias.target, path: alias.display, source: page.source });
      } else { setPathError(aliasErrorText(observation.outcome.error)); return; }
      // Alias-name windows are cache-only; remote children are never enumerated.
      if (observation.completions || path()?.target.kind !== "local" || path()?.alias?.dynamic_resolution) return;
    } else if (observation?.kind === "path") {
      try {
        const response = await execute("folders.resolve", { path: value, context: captured });
        if (!alive || read !== pathRead) return;
        if (!response || !("FolderDestination" in response)) throw new Error("expected a folder destination");
        setPath(response.FolderDestination);
      } catch (error) { if (alive && read === pathRead) setPathError(error instanceof Error ? error.message : String(error)); }
    } else return;
    if (!alive || read !== pathRead) return;
    if (path()?.target.kind !== "local") return;
    try {
      completionIssued = true;
      const response = await execute("folders.complete", { intent: completionIntent, generation: read, text: value, context: captured, len: 50,
        ...(path()?.alias?.dynamic_resolution ? { dynamic_resolution: path()!.alias!.dynamic_resolution } : {}) });
      if (!response || !("FolderCompletion" in response)) throw new Error("expected folder completion");
      let page = response.FolderCompletion;
      while (alive && read === pathRead) {
        if (page.intent !== completionIntent || page.generation !== read || page.text !== value) return;
        setCompletion(page);
        if (page.status !== "pending") break;
        await new Promise(resolve => setTimeout(resolve, 20));
        if (!alive || read !== pathRead) return;
        const result = await query({ FolderCompletion: { intent: completionIntent, generation: read } });
        if (!("FolderCompletion" in result)) throw new Error("expected folder completion");
        page = result.FolderCompletion;
      }
    } catch (error) {
      if (alive && read === pathRead) setCompletion({ intent: completionIntent, generation: read, text: value, status: "failed", rows: [], scanned: 0, incomplete: false,
        error: { kind: "Vfs", reason: error instanceof Error ? error.message : String(error), action: null, target: null } });
    }
  }
  async function activate(mode?: FolderOpenMode) {
    if (aliasCompletions() && pathIndex() >= 0) { await acceptCompletion(); return; }
    if (!canOpen() || !controller) return;
    setMenu(false); setActionError(null);
    const heading = selectedHeading();
    if (heading) { if (mode === "new_tab") openGroupAsTabs(heading); else await controller.fold(false); return; }
    if (selectedPair()) { await activatePair(); return; }
    const selected = selectedDestination(), alias = selected?.alias ?? undefined;
    const destination = explicit() ? alias && pathIndex() < 0 && acceptedChild !== selected ? { path: text() } : { target: selected!.target } : undefined;
    const result = await controller.activate(mode ?? props.initialMode, destination, explicit() ? existingTabs()[0] : undefined, alias);
    if (result && alive && dialog?.open) { confirmed = true; close(); }
  }
  async function acceptCompletion() {
    const index = Math.max(0, pathIndex()), alias = aliasCompletions()?.rows?.[index];
    if (alias) { await input(alias.insert_text); await controller?.selectAlias(); return; }
    const child = completion()?.rows[index]?.destination;
    if (child) await input(child.alias?.text ?? child.path.replace(/[/\\]$/, "") + "/", child.alias ? child : null);
  }
  // The outcome outlives the picker: the shell shows it, with Undo open, once this dialog has closed.
  function finishPlace() {
    if (alive && dialog?.open) { confirmed = true; close(); }
  }
  async function activatePair(options?: PairOptions) {
    const row = selectedPair();
    if (!row || !canOpen() || !controller) return;
    setMenu(false); setActionError(null);
    const result = await controller.activatePair(options);
    if (!result) return;
    void placeFeedback.showPair(result, { name: row.name, paths: { left: row.left.path, right: row.right.path } });
    finishPlace();
  }
  async function runGroup(groupId: string, acceptTruncation: boolean) {
    if (!controller) return;
    setFailure(null);
    const name = state().page?.groups?.find(group => group.id === groupId)?.name;
    const result = await controller.activateGroup(groupId, acceptTruncation);
    if (result) { void placeFeedback.showGroup(result, name); finishPlace(); return; }
    const detail = state().groupFailure;
    if (detail && alive) setFailure(await placeFeedback.describeGroupResult(detail, name));
    search?.focus();
  }
  function openGroupAsTabs(section: { id?: string | null; name?: string | null; eligible: number }) {
    const group = { id: section.id ?? "", name: section.name ?? "", eligible: section.eligible };
    if (busy() || !controller || !group.eligible) return;
    setMenu(false); setActionError(null);
    if (group.eligible > GROUP_TAB_LIMIT) controller.askGroupTruncation(group); else void runGroup(group.id, false);
  }
  function cancelTruncation() { controller?.cancelGroupTruncation(); search?.focus(); }
  async function addBothPanes() {
    const captured = context();
    if (busy() || !captured || !store()?.mutations_available) return;
    setSaving(true); setActionError(null);
    try {
      const result = await execute("hotlist.add", { both_panes: captured, expected_revision: state().page?.store_revision });
      if (!result || !("FavoriteMutation" in result)) throw new Error("expected a persisted favorite result");
      if (!alive) return;
      setFeedback(result.FavoriteMutation);
      await controller?.refresh(); await refreshCurrent();
    } catch (error) { if (alive) setActionError(bothPanesFailure(error)); }
    finally { if (alive) setSaving(false); }
  }
  async function addCurrent() {
    if (busy() || !context()) return;
    setSaving(true); setActionError(null);
    try {
      const result = await query({ FolderFavoriteDraft: { source: context()!.source } });
      if (!("FolderFavoriteDraft" in result)) throw new Error("expected a captured favorite draft");
      if (!result.FolderFavoriteDraft.target) { setRemoteDraft(result.FolderFavoriteDraft); return; }
      await saveFavorite();
    } catch (error) { setActionError(error instanceof Error ? error.message : String(error)); }
    finally { if (alive) setSaving(false); }
  }
  async function saveFavorite(record?: FavoriteRecord) {
    setSaving(true); setActionError(null);
    try {
      const result = await execute("hotlist.add", { ...(record ? { record } : { source: context()!.source }), expected_revision: state().page?.store_revision });
      if (!result || !("FavoriteMutation" in result)) throw new Error("expected a persisted favorite result");
      if (!alive) return;
      setFeedback(result.FavoriteMutation); setPendingFavorite(null); setUnsavedFavorite(null);
      await controller?.refresh(); await refreshCurrent();
    } catch (error) {
      if (alive) { if (record) setPendingFavorite(record); setActionError((record ? "Connection saved; favorite not saved. " : "") + (error instanceof Error ? error.message : String(error))); }
    } finally { if (alive) setSaving(false); }
  }
  function savedConnection(id: string | null) {
    const draft = remoteDraft(); setRemoteDraft(null);
    if (!draft?.connection) return;
    if (!id) {
      setUnsavedFavorite({ name: draft.name, targetKind: "saved_connection", relativePath: draft.connection.relative_path });
      setActionError("Connection saved; favorite not saved. Choose the saved connection to finish saving this folder.");
      return;
    }
    const record: FavoriteRecord = { id: "", name: draft.name,
      target: { kind: "saved_connection", connection_id: id, relative_path: draft.connection.relative_path } };
    setPendingFavorite(record); void saveFavorite(record);
  }
  function networkDraft(draft: FolderFavoriteDraft): NetworkLocationDraft {
    const remote = draft.connection!;
    return remote.kind !== "smb"
      ? { type: remote.kind, ...transportDraft(remote), intent: "save", nickname: remote.host, host: remote.host, port: remote.port ?? 22, username: remote.username ?? "", remote_root: remote.remote_root ?? "/", auto_reconnect: false }
      : { type: "smb", intent: "save", nickname: remote.host, host: remote.host, share: remote.share ?? "", auto_reconnect: false };
  }
  async function signIn() {
    const attempt = state().progress?.connection_attempt;
    if (attempt == null || busy()) return;
    try {
      setReconnect(await loadFolderConnectionOptions(attempt));
    } catch (error) { setActionError(error instanceof Error ? error.message : String(error)); }
  }
  async function retryOpen() {
    setReconnect(null);
    const result = await controller?.retry();
    if (result && alive && dialog?.open) { confirmed = true; close(); }
  }
  async function undo() {
    const saved = feedback(); if (!saved?.undo_token || busy()) return;
    setSaving(true); setActionError(null);
    try {
      const result = await execute("hotlist.undo", { expected_revision: saved.revision, mutation: { kind: "undo", token: saved.undo_token } });
      if (!result || !("FavoriteMutation" in result)) throw new Error("Expected a favorite Undo receipt");
      controller?.relocationUndone(saved); setFeedback(null); await controller?.refresh(); await refreshCurrent();
    }
    catch (error) { setActionError(error instanceof Error ? error.message : String(error)); }
    finally { setSaving(false); }
  }
  function closeRelocation() {
    if (saving()) return;
    if (!controller?.closeRelocation()) return;
    queueMicrotask(() => document.getElementById(selectedOption() ?? "")?.focus());
  }
  function repairRelocation() {
    const id = state().relocation?.observation.favorite_id;
    if (!id || state().relocation?.submitting) return;
    closeRelocation(); void manage(id);
  }
  async function removeRelocation() {
    const prompt = state().relocation;
    const id = prompt?.observation.favorite_id ?? selectedRow()?.favorite_id;
    const revision = state().page?.store_revision ?? prompt?.revision;
    if (!id || !revision || prompt?.submitting || saving()) return;
    setSaving(true); setActionError(null);
    try {
      const result = await execute("hotlist.remove", { expected_revision: revision, mutation: { kind: "remove", id } });
      if (!result || !("FavoriteMutation" in result)) throw new Error("Expected a favorite removal receipt");
      setFeedback(result.FavoriteMutation); controller?.closeRelocation(); await controller?.refresh();
    } catch (error) { setActionError(error instanceof Error ? error.message : String(error)); }
    finally { setSaving(false); }
  }
  /** What the one-line row leaves out: open tab, preset, connection and the last open. */
  function rowDetail(row: FolderSearchRow): string {
    return [...new Set(row.existing_tabs.map(tab => `Open in a ${tab.pane}-pane tab`)), presetSummary(row.view), availabilityNote(row.availability), recordedHealthLabel(row.health)].filter(Boolean).join(" · ");
  }
  function pairDetail(pair: FolderSearchPairRow): string {
    return [...[pair.left, pair.right].map(side => {
      const detail = [presetSummary(side.view), availabilityNote(side.availability)].filter(Boolean).join(", ");
      return detail && (side.side === "left" ? "Left: " : "Right: ") + detail;
    }), recordedHealthLabel(pair.health)].filter(Boolean).join(" · ");
  }
  /** The group of the selected favorite, for Open group as tabs. */
  function selectedGroup() {
    const own = controller?.selectedGroup();
    if (own && !explicit()) return own;
    const name = selectedRow()?.favorite_id ? selectedRow()?.group : selectedPair()?.group;
    return name ? state().page?.groups?.find(group => group.name === name) : undefined;
  }
  /** The saved favorite (folder or pair) behind the selected row, if any. */
  function selectedFavorite(): { id: string; name: string } | null {
    if (explicit()) return null;
    const pair = selectedPair();
    if (pair) return { id: pair.id, name: pair.name };
    const row = selectedRow();
    return row?.favorite_id ? { id: row.favorite_id, name: row.name } : null;
  }
  function askRemove() {
    const favorite = selectedFavorite();
    if (!favorite || busy()) return;
    setMenu(false); setRemoving(favorite);
  }
  function cancelRemove() { setRemoving(null); search?.focus(); }
  /** Revision-checked remove; the saved feedback offers Undo. */
  async function confirmRemove() {
    const favorite = removing(), revision = state().page?.store_revision;
    if (!favorite || !revision || saving()) return;
    setSaving(true); setActionError(null);
    try {
      const result = await execute("hotlist.remove", { expected_revision: revision, mutation: { kind: "remove", id: favorite.id } });
      if (!result || !("FavoriteMutation" in result)) throw new Error("Expected a favorite removal receipt");
      setFeedback(result.FavoriteMutation); setRemoving(null); await controller?.refresh();
    } catch (error) { setActionError(error instanceof Error ? error.message : String(error)); }
    finally { setSaving(false); search?.focus(); }
  }
  async function manage(id?: string, focusName = false) {
    if (busy()) return;
    try { await execute("hotlist.manage_open"); setManager({ id, focusName }); setMenu(false); }
    catch (error) { setActionError(error instanceof Error ? error.message : String(error)); }
  }
  async function copyPath() {
    const value = explicit() ? selectedDestination()?.path : detailDestination(state().details?.folder)?.path ?? selectedRow()?.dynamic?.template ?? selectedRow()?.path; if (!value) return;
    try { await writeClipboardText(value); setActionError(null); }
    catch (error) { setActionError("Could not copy path: " + (error instanceof Error ? error.message : String(error))); }
  }
  function onKeyDown(event: KeyboardEvent) {
    event.stopPropagation();
    if (state().relocation?.visible) {
      if (event.key === "Escape") { event.preventDefault(); closeRelocation(); }
      else if (event.key === "Tab") trapTabFocus(relocationElement, event);
      else if (!(event.target instanceof HTMLButtonElement && (event.key === "Enter" || event.key === " "))) event.preventDefault();
      return;
    }
    if (state().creationPrompt) { event.preventDefault(); return; }
    if (state().opening && event.key !== "Escape") {
      if (event.key === "Tab") { trapTabFocus(dialog, event); return; }
      if (event.target instanceof HTMLButtonElement && (event.key === "Enter" || event.key === " ")) return;
      event.preventDefault(); return;
    }
    if (removing()) {
      if (event.key === "Escape") { event.preventDefault(); cancelRemove(); }
      else if (event.key === "Tab") trapTabFocus(removeElement, event);
      return;
    }
    if (state().truncation) {
      if (event.key === "Escape") { event.preventDefault(); cancelTruncation(); }
      else if (event.key === "Tab") trapTabFocus(truncationElement, event);
      else if (!(event.target instanceof HTMLButtonElement && (event.key === "Enter" || event.key === " "))) event.preventDefault();
      return;
    }
    // F2 renames and Delete removes the selected favorite. The picker
    // reserves both keys (no picker binding can take them); Delete acts only
    // when it would not edit the search text: caret at the end, no selection.
    if (!event.repeat && !event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey && selectedFavorite()) {
      if (event.key === "F2") { event.preventDefault(); void manage(selectedFavorite()!.id, true); return; }
      if (event.key === "Delete" && event.target === search && search.selectionStart === search.value.length && search.selectionEnd === search.value.length) {
        event.preventDefault(); askRemove(); return;
      }
    }
    if (isTextEntryKey(event, composing)) return;
    // These browser keys stay consumed even when unbound, unavailable, or
    // while the picker is suspended beneath its transfer confirmation.
    if (event.key === "F5" || event.key === "F6") event.preventDefault();
    if (transferPending() || transferOpen()) { event.preventDefault(); return; }
    const transfer = transferKeys.feed(event, bindings());
    if (transfer.consumed) {
      event.preventDefault();
      if (transfer.operation && !event.repeat) void transferHere(transfer.operation);
      if (transfer.showTarget && !event.repeat) {
        if (explicit()) void controller?.previewAlias(aliasDynamic()?.class !== "no_io"); else void controller?.preview(selectedPair() ? focusedSide : undefined, true);
      }
      return;
    }
    if (shortcuts()?.includes(chordFromEvent(event) ?? "")) {
      event.preventDefault(); if (!event.repeat && !busy()) showView(nextView().id); return;
    }
    if ((event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) && !explicit()) {
      event.preventDefault(); openRowMenu(); return;
    }
    if (event.key === "Escape") { transferKeys.reset(); event.preventDefault(); stepBack(); return; }
    const chord = chordFromEvent(event) ?? "";
    if (!event.repeat && chord === bindings()?.pair_current_tabs) { event.preventDefault(); void activatePair({ mode: "current_tabs", swap: false }); return; }
    if (!event.repeat && chord === bindings()?.pair_swapped) { event.preventDefault(); void activatePair({ mode: "new_tabs", swap: true }); return; }
    if (!event.repeat && chord === bindings()?.add_both_panes) { event.preventDefault(); void addBothPanes(); return; }
    if (!event.repeat && chord === bindings()?.undo_open) { event.preventDefault(); void placeFeedback.undo(); return; }
    if (/^[1-9]$/.test(event.key) && chord === bindings()?.quick_key_modifier + "+" + event.key) {
      event.preventDefault();
      void controller?.activateSlot(Number(event.key)).then(result => { if (result && alive && dialog?.open) { confirmed = true; close(); } });
      return;
    }
    const target = event.target as HTMLElement;
    if (menuElement?.contains(target)) {
      const items = [...menuElement.querySelectorAll<HTMLButtonElement>("button:not([disabled])")];
      const next = paletteKeyIndex(items.indexOf(target as HTMLButtonElement), items.length, event.key, { pageStep: items.length });
      if (next !== null) { event.preventDefault(); items[next]?.focus(); return; }
    } else if (!target.closest(".favorites-picker__confirm, .favorites-picker__full-path")) {
      // The list keys and typing work wherever focus sits in the picker, not only in the search field.
      const rows = options(), plain = !event.altKey && !event.shiftKey && !event.metaKey;
      if (!explicit() && !text().length && plain) {
        const group = controller?.selectedGroup();
        if (event.ctrlKey && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
          event.preventDefault(); search?.focus(); controller?.moveGroup(event.key === "ArrowDown" ? 1 : -1); revealSelected(); return;
        }
        if (!event.ctrlKey && group && event.key === (group.folded ? "ArrowRight" : "ArrowLeft")) {
          event.preventDefault(); if (!event.repeat) void controller?.fold(!group.folded); return;
        }
      }
      // The controller adds a step to where the highlight is going and keeps it in the list; here the list has no ends.
      const current = explicit() ? rows.findIndex(row => row.getAttribute("aria-selected") === "true") : 1e6;
      const count = explicit() ? rows.length : 2e6;
      const next = paletteKeyIndex(current, count, event.key, { ctrlKey: event.ctrlKey, filterActive: text().length > 0,
        pageStep: palettePageStep(results?.clientHeight ?? 0, Math.max(0, ...rows.map(row => row.offsetHeight))) });
      if (next !== null) {
        event.preventDefault(); search?.focus();
        if (explicit()) setPathIndex(index => Math.max(-1, Math.min(completionCount() - 1, index + next - current)));
        else controller?.move(event.key === "Home" ? -Infinity : event.key === "End" ? Infinity : next - current);
        revealSelected(); return;
      }
      // Focus moves before the browser inserts the character, so it lands in the field.
      if (target !== search && [...event.key].length === 1 && event.key !== " " && !event.ctrlKey && !event.altKey && !event.metaKey) { search?.focus(); return; }
    }
    if (event.target === search && [bindings()?.open, bindings()?.new_tab, bindings()?.other].includes(chord)) {
      event.preventDefault(); void activate(chord === bindings()?.new_tab ? "new_tab" : chord === bindings()?.other ? "other" : undefined);
    } else if (event.target === search && event.key === "Tab" && !event.shiftKey && explicit() && completionCount() > 0) {
      event.preventDefault(); void acceptCompletion();
    } else trapTabFocus(dialog, event);
  }
  function outside(event: PointerEvent) {
    if (state().relocation?.submitting) return;
    if (state().relocation?.visible) { if (event.target === dialog) { event.preventDefault(); closeRelocation(); } return; }
    if (!dialog || event.target !== dialog || manager() || remoteDraft() || reconnect() || transferPending() || transferOpen()) return;
    const rect = dialog.getBoundingClientRect();
    if (event.clientX >= rect.left && event.clientX <= rect.right && event.clientY >= rect.top && event.clientY <= rect.bottom) return;
    event.preventDefault(); event.stopPropagation();
    const absorb = (click: MouseEvent) => { click.preventDefault(); click.stopImmediatePropagation(); cleanup(); };
    const cleanup = () => { clearTimeout(timer); document.removeEventListener("click", absorb, true); };
    const timer = setTimeout(cleanup, 500); document.addEventListener("click", absorb, true);
    if (menu()) setMenu(false); else close();
  }

  return <>
    {/* Single layer (UX-17, FV2): while the manager is open the picker is
        hidden, not stacked behind it; closing the manager shows it again. */}
    <dialog ref={dialog} class="shell-overlay favorites-picker" classList={{ "favorites-picker--behind": !!manager() }} data-testid="favorites-picker" aria-labelledby="favorites-title"
      onClose={onClose} onKeyDown={onKeyDown} onPointerDown={outside}
      onCancel={event => { event.preventDefault(); if (state().relocation?.visible) { closeRelocation(); return; } if (state().creationPrompt) { controller?.closeCreation(); return; } if (transferPending() || transferOpen()) return; if (state().truncation) { cancelTruncation(); return; } stepBack(); }}>
      <Show when={state().relocation?.visible && state().relocation}>{prompt => <div ref={relocationElement} class="favorites-picker__confirm favorites-picker__relocation" role="alertdialog" aria-modal="true" aria-label="Relocated favorite" data-testid="favorite-relocation-prompt" aria-busy={prompt().submitting}>
        <span class="favorites-picker__pane" data-testid="favorite-relocation-pane">{relocationPane() === "right" ? "Right pane" : "Left pane"}</span>
        <p role="status">{prompt().message}</p>
        <Show when={prompt().observation.status === "offered" && (prompt().result || (!prompt().canUpdate && !prompt().canOpenOnce))}>
          <p class="favorites-picker__full-path" aria-label="Offered full path">{relocationCandidate()}</p>
        </Show>
        <Show when={prompt().canUpdate}><button type="button" class="shell-overlay__btn shell-overlay__btn--primary" disabled={prompt().submitting || saving()} onClick={() => void controller?.confirmRelocation("update_and_open")}>Update and open</button></Show>
        <Show when={prompt().canOpenOnce}><button type="button" class="shell-overlay__btn" disabled={prompt().submitting || saving()} onClick={() => void controller?.confirmRelocation("open_once")}>Open once</button></Show>
        <button type="button" class="favorites-picker__link" disabled={prompt().submitting || saving()} onClick={repairRelocation}>Edit path</button>
        <button type="button" class="favorites-picker__link" disabled={prompt().submitting || saving()} onClick={() => void removeRelocation()}>Remove favorite</button>
        <button type="button" class="shell-overlay__btn" disabled={prompt().submitting || saving()} onClick={closeRelocation}>Cancel</button>
      </div>}</Show>
      <Show when={state().creationPrompt}>{handoff => <div class="favorites-picker__creation">
        <NamePrompt commandId="hotlist.create_missing_folder" missing={{ plan: handoff().plan, submitted: !!state().creationSubmitted, result: state().creation, error: state().creationError,
          onOperations: job => { props.onOpenQueue?.(job); close(); } }} onCancel={() => { controller?.closeCreation(); if (!state().creationPrompt) search?.focus(); }}
          onConfirm={() => void controller?.confirmCreation().then(result => {
            if (result?.status === "opened") { if (result.pair_open) void placeFeedback.showPair(result.pair_open, { name: selectedPair()?.name }); finishPlace(); }
          })} />
      </div>}</Show>
      <div class="favorites-picker__content" inert={!!state().creationPrompt || !!state().relocation?.visible}>
      <header class="favorites-picker__header">
        <div class="favorites-picker__heading"><h2 id="favorites-title" class="shell-overlay__title">Favorites</h2>
          <span class="favorites-picker__pane">{context() ? context()!.source.pane === "right" ? "Right pane" : "Left pane" : "Capturing pane…"}</span>
          <button type="button" class="favorites-picker__close" aria-label="Close Favorites" onClick={close}><Glyph path={phosphorPaths.close} /></button></div>
        <input ref={search} type="search" class="shell-overlay__filter favorites-picker__search" data-testid="favorites-search"
          role="combobox" aria-autocomplete="list" aria-expanded="true" aria-controls="favorites-results" aria-activedescendant={selectedOption()}
          aria-label="Search favorites or enter a folder path" placeholder="Search favorites, enter a path or @alias/sub" value={text()} disabled={!context()} readOnly={state().opening}
          onInput={event => { if (!state().opening) void input(event.currentTarget.value); }} onCompositionStart={() => { composing = true; }} onCompositionEnd={() => { composing = false; }} />
        <div class="favorites-picker__sources" role="group" aria-label="Views"><For each={views().map(view => view.id)}>{id => {
          const view = () => views().find(view => view.id === id)!, invalid = () => id === "project" && projectStatus() === "invalid";
          return <button type="button" data-view={id} aria-pressed={state().source === id} disabled={busy()} onClick={() => showView(id)}>{view()?.label}
            <Show when={id === "favorites" && store()?.total}>{total => <span class="favorites-picker__count"> {String(total())}</span>}</Show>
            <Show when={invalid()}><span class="favorites-picker__warning"> <Glyph path={phosphorPaths.warning} />Invalid</span></Show></button>;
        }}</For>
          <Show when={groups().length > 1}><button type="button" class="favorites-picker__fold-all" disabled={busy() || state().loading}
            onClick={() => { void controller?.foldAll(!groups().some(group => group.folded)); search?.focus(); }}>{groups().some(group => group.folded) ? "Unfold all" : "Fold all"}</button></Show>
        </div>
      </header>
      <div ref={results} class="favorites-picker__results" aria-busy={state().loading} onScroll={onScroll}>
        <Show when={initialContext.error}><p class="shell-overlay__error" role="alert">{String(initialContext.error)}</p></Show>
        <Show when={state().page?.diagnostic}><p class="shell-overlay__error" role="alert">{state().page?.diagnostic}</p></Show>
        <Show when={state().source === "project"}>
          <Show when={projectStatus() === "active"}><div class="favorites-picker__section" data-testid="favorites-section-project"><ProjectRootDetails root={state().page?.project?.root} /></div></Show>
          <ProjectPlacesNotice project={state().page?.project} disabled={busy()} onShowFile={() => void showProjectFile()} />
        </Show>
        <Show when={state().source === "suggested" && !explicit()}><p class="favorites-picker__status">Folders you use often.
          <button type="button" class="favorites-picker__link" data-testid="why-suggested" aria-label="Why suggested? Opens the folder suggestion settings" onClick={whySuggested}>Why suggested?</button></p></Show>
        <Show when={!explicit() && items().length && state().page && outlineOf(state().page!).sections[0]?.kind === "elsewhere"}><p class="favorites-picker__empty">No favorite matches.</p></Show>
        <ul ref={list} id="favorites-results" role="listbox" aria-label="Folder results">
          <Show when={explicit()} fallback={<>
            <li role="presentation" class="favorites-picker__gap" style={{ "--positions": before() }} />
            <Show when={above()}>{section => <GroupLine id={"above-" + section().id} section={section()} selected={false} pane={context()?.source.pane ?? "left"} disabled={busy()}
              onToggle={() => { void controller?.fold(true, section().id!); search?.focus(); }} onOpenTabs={() => openGroupAsTabs(section())} />}</Show>
            <For each={items().map(item => item.id)}>{(id, index) => {
              const item = () => items()[index()]!, selected = () => id === state().selectedId;
              const line = () => ({ id: optionId(id), selected: selected(), indent: sectionAt(state().page, state().page!.offset + index())?.kind === "group" });
              const open = (dynamic: boolean) => { controller?.select(id); if (!dynamic) void activate(); };
              return <>
                <Show when={item()?.kind === "heading" && (item() as { section: FolderOutlineSection }).section}>{section =>
                  <Show when={section().kind === "group"} fallback={<li role="presentation" class="favorites-picker__line favorites-picker__divider" data-testid="favorites-section-elsewhere">Not in favorites</li>}>
                    <GroupLine id={optionId(id)} section={section()} selected={selected()} pane={context()?.source.pane ?? "left"} disabled={busy()}
                      onToggle={() => { void controller?.fold(!section().folded, section().id!); search?.focus(); }} onOpenTabs={() => openGroupAsTabs(section())} /></Show>}</Show>
                <Show when={item()?.kind === "folder" && (item() as { row: FolderSearchRow }).row}>{row => <>
                  <FolderLine {...line()} row={row()} source={state().source} typed={typed()} pane={context()?.source.pane} keyModifier={bindings()?.quick_key_modifier}
                    onOpen={() => open(!!row().dynamic)} onMenu={() => { controller?.select(id); openRowMenu(); }} />
                  <Show when={rowError()?.id === id ? rowError()!.message : row().project && state().failedRowId === id ? state().error : null}>{message =>
                    <li role="presentation"><p class="favorites-picker__row-error" role="alert" data-testid={row().project ? "project-row-error" : "suggestion-row-error"}>{message()}</p></li>}</Show></>}</Show>
                <Show when={item()?.kind === "pair" && (item() as { pair: FolderSearchPairRow }).pair}>{pair =>
                  <PairLine {...line()} pair={pair()} typed={typed()} keyModifier={bindings()?.quick_key_modifier}
                    onOpen={() => open(!!pair().left.dynamic || !!pair().right.dynamic)} onMenu={() => { controller?.select(id); openRowMenu(); }} />}</Show>
              </>;
            }}</For>
            <li role="presentation" class="favorites-picker__gap" style={{ "--positions": after() }} /></>}>
            <Show when={path()}>{destination => <li id={optionId("path")} role="option" aria-selected={pathIndex() === -1}
              class="favorites-picker__row" classList={{ "favorites-picker__row--selected": pathIndex() === -1 }}
              aria-label={["Open path", destination().alias?.label, destination().alias?.text, displayPath(destination().path), destination().alias?.connection_label].filter(Boolean).join(", ")}
              onPointerDown={event => event.preventDefault()} onClick={() => { setPathIndex(-1); void activate(); }}>
              <Glyph path={phosphorPaths.dirOpen} /><span class="favorites-picker__identity"><span class="favorites-picker__name">Open path<Show when={destination().alias}>{alias => <> · {alias().label}</>}</Show></span>
                <Show when={destination().alias}>{alias => <span class="favorites-picker__path">{alias().text}<Show when={alias().connection_label}>{label => <> · {label()}</>}</Show></span>}</Show>
                <span class="favorites-picker__path">{displayPath(destination().path)}</span></span>
            </li>}</Show>
            <For each={aliasCompletions()?.rows ?? []}>{(row, index) => <li id={optionId("complete-" + index())} role="option" aria-selected={pathIndex() === index()}
              class="favorites-picker__row" classList={{ "favorites-picker__row--selected": pathIndex() === index() }} aria-label={row.label + ", " + row.insert_text + ", alias completion"}
              onPointerDown={event => event.preventDefault()} onClick={() => { setPathIndex(index()); void acceptCompletion(); }}>
              <Glyph path={phosphorPaths.dir} /><span class="favorites-picker__identity"><span class="favorites-picker__name">{row.label}</span><span class="favorites-picker__path">{row.insert_text} · {displayPath(row.display)}</span></span>
            </li>}</For>
            <For each={completion()?.rows ?? []}>{(row, index) => <li id={optionId("complete-" + index())} role="option" aria-selected={pathIndex() === index()}
              class="favorites-picker__row" classList={{ "favorites-picker__row--selected": pathIndex() === index() }}
              aria-label={row.name + ", " + displayPath(row.destination.path) + ", folder completion"} onPointerDown={event => event.preventDefault()} onClick={() => { setPathIndex(index()); void activate(); }}>
              <Glyph path={phosphorPaths.dir} /><span class="favorites-picker__identity"><span class="favorites-picker__name">{row.name}</span><span class="favorites-picker__path">{displayPath(row.destination.path)}</span></span>
            </li>}</For>
          </Show>
        </ul>
        <Show when={state().groupFailure ? failure() : null}>{model => <div class="favorites-picker__failure" role="alert" data-testid="place-failure">
          <PlaceOutcome model={model()} onConnection={() => {}} /></div>}</Show>
        <Show when={state().truncation}>{ask => <div ref={truncationElement} class="favorites-picker__confirm" role="alertdialog" aria-modal="false" aria-label="Open group as tabs">
          <p>Only the first {ask().limit} of {ask().eligible} folders in {ask().name} will open as tabs in the {paneName(context()?.source.pane ?? "left")}.</p>
          <button type="button" class="shell-overlay__btn shell-overlay__btn--primary" disabled={busy()} ref={element => queueMicrotask(() => element.focus())} onClick={() => void runGroup(ask().groupId, true)}>Open first {ask().limit}</button>
          <button type="button" class="shell-overlay__btn" onClick={cancelTruncation}>Cancel</button>
        </div>}</Show>
        <Show when={removing()}>{favorite => <div ref={removeElement} class="favorites-picker__confirm" role="alertdialog" aria-modal="false" aria-label="Remove favorite" data-testid="favorite-remove-confirm">
          <p>Remove the favorite “{favorite().name}”? The folder itself is not touched.</p>
          <button type="button" class="shell-overlay__btn shell-overlay__btn--primary" disabled={saving()} ref={element => queueMicrotask(() => element.focus())} onClick={() => void confirmRemove()}>Remove</button>
          <button type="button" class="shell-overlay__btn" disabled={saving()} onClick={cancelRemove}>Cancel</button>
        </div>}</Show>
        <Show when={!explicit() && !state().loading && !items().length && !state().page?.diagnostic}><p class="favorites-picker__empty">
          {text() ? "No matching folders. Try another search or enter a full path." : state().source === "recent" ? "No recent folders yet." : state().source === "suggested" ? "No suggested folders." : state().source === "open_tabs" ? "No folder tabs are open." : state().source === "project" ? "This project lists no places." : "No favorites yet. Add this folder, or enter a path above."}</p></Show>
      </div>
      {/* Outside the scrolling list, so an outcome is never hidden below the rows. */}
        <Show when={state().page?.outline?.fold_diagnostic}>{reason => <p class="favorites-picker__status" role="status" data-testid="fold-diagnostic">{reason()}</p>}</Show>
        <Show when={suggestionNotice()}>{notice => <p class="favorites-picker__status" role="status" data-testid="suggestion-notice">{notice()} Choose another result to continue.</p>}</Show>
        <Show when={recentNotice()}>{notice => <p class="favorites-picker__status" role="status" data-testid="recent-notice">{notice()}</p>}</Show>
        <Show when={state().selectionMissing && !suggestionNotice()}><p class="favorites-picker__status" role="status">The selected folder is no longer available. Choose another result.</p></Show>
        <Show when={completion()?.incomplete}><p class="favorites-picker__status" role="status">More folders may match. Type more of the name to narrow completion.</p></Show>
        <Show when={aliasCompletions()?.more}><p class="favorites-picker__status" role="status">More aliases match. Type more of the name to narrow completion.</p></Show>
        <Show when={completion()?.error}><p class="favorites-picker__status">{completion()?.error?.reason}</p></Show>
        <Show when={bannerError()}><p class="shell-overlay__error" role="alert" data-testid="favorites-error">
          {bannerError()}<Show when={pendingFavorite()}><button type="button" class="favorites-picker__link" disabled={busy()}
            onClick={() => void saveFavorite(pendingFavorite()!)}>Retry saving favorite</button></Show>
          <Show when={unsavedFavorite()}><button type="button" class="favorites-picker__link" onClick={() => setManager({ draft: unsavedFavorite()! })}>Choose saved connection</button></Show>
          <Show when={state().progress?.offer_forget && selectedRow() && isSuggestion(selectedRow()!)}><button type="button" class="favorites-picker__link" disabled={busy()}
            data-testid="missing-forget" onClick={() => void forgetSelected(false)}>Forget suggestion</button></Show>
          <Show when={state().progress?.connection_attempt != null}><button type="button" class="favorites-picker__link" disabled={busy()} onClick={() => void signIn()}>Connection options…</button></Show>
          <Show when={state().refusal}><Show when={!state().failedPair}><button type="button" class="favorites-picker__link" disabled={busy()} onClick={() => void retryOpen()}>Retry opening</button></Show>
            <Show when={state().failedPair ?? selectedRow()?.favorite_id}>{id => <button type="button" class="favorites-picker__link" onClick={() => void manage(id())}>Repair favorite…</button>}</Show>
            <Show when={!state().relocation && selectedRow()?.favorite_id}>{id => <>
              <button type="button" class="favorites-picker__link" disabled={busy()} onClick={() => void manage(id())}>Edit path</button>
              <button type="button" class="favorites-picker__link" disabled={busy()} onClick={() => void removeRelocation()}>Remove favorite</button>
            </>}</Show>
          </Show></p></Show>
      <footer ref={footer} class="favorites-picker__footer">
        <Show when={!state().relocation?.visible && state().relocation}>{prompt => <p class="favorites-picker__status" role="status" data-testid="favorite-relocation-status">{prompt().message}
          <button type="button" class="favorites-picker__link" disabled={busy()} onClick={repairRelocation}>Edit path</button>
          <button type="button" class="favorites-picker__link" disabled={busy()} onClick={() => void removeRelocation()}>Remove favorite</button>
        </p>}</Show>
        <Show when={explicit() && aliasDynamic()}>{dynamic => <DynamicTargetDetail dynamic={dynamic()} detail={state().aliasDetail} binding={bindings()?.show_target}
          onShow={() => void controller?.previewAlias(dynamic().class === "file_system")} onCancel={() => controller?.cancelPreview()} onEdit={() => void manage(unresolvedAlias()?.favorite_id)} />}</Show>
        <Show when={!explicit() && selectedRow()?.dynamic}>{dynamic => <DynamicTargetDetail dynamic={dynamic()} detail={state().details?.folder} binding={bindings()?.show_target}
          onCreate={state().details?.folder && controller?.creationHandoff() ? () => controller?.beginCreation() : undefined}
          onShow={() => void controller?.preview(undefined, dynamic().class === "file_system")} onCancel={() => controller?.cancelPreview()} onEdit={() => void manage(selectedRow()!.favorite_id!)} />}</Show>
        <Show when={selectedPair()}>{pair => <For each={(["left", "right"] as const).filter(side => pair()[side].dynamic)}>{side =>
          <div onFocusIn={() => { focusedSide = side; }}><span class="favorites-picker__side">{side === "left" ? "Left" : "Right"}</span>
            <DynamicTargetDetail dynamic={pair()[side].dynamic!} detail={state().details?.[side]} binding={bindings()?.show_target}
              onCreate={state().details?.[side] && controller?.creationHandoff(side) ? () => controller?.beginCreation(side) : undefined}
              onShow={() => { focusedSide = side; void controller?.preview(side, pair()[side].dynamic!.class === "file_system"); }} onCancel={() => controller?.cancelPreview(side)} onEdit={() => void manage(pair().id)} /></div>
        }</For>}</Show>
        <Show when={state().resolutionChanged}><p class="favorites-picker__status" role="status">The target changed. Review the new destination and activate again.</p></Show>
        <Show when={feedback()}>{saved => <p class="favorites-picker__feedback" role="status" data-testid="favorite-saved">
          {saved().changed ? "Saved" : "Already saved"}<button type="button" class="favorites-picker__link" onClick={() => void manage(saved().record_id ?? undefined)}>Edit</button>
          <Show when={saved().undo_token}><button type="button" class="favorites-picker__link" data-testid="favorite-undo" disabled={busy()} onClick={() => void undo()}>Undo</button></Show></p>}</Show>
        <Show when={!feedback() && currentDraft()?.saved_id}><p class="favorites-picker__feedback" role="status">Current folder is saved.
          <button type="button" class="favorites-picker__link" onClick={() => void manage(currentDraft()!.saved_id!)}>Edit</button></p></Show>
        <Show when={currentError()}><p class="favorites-picker__status" role="status">{currentError()}</p></Show>
        <Show when={state().opening}><p class="favorites-picker__status" role="status">{state().openingPlace ? "Opening…" : "Opening folder…"} {state().placeProgress === "slow" ? "slow" : state().placeProgress === "stalled" ? "stalled — still waiting" : ""}
          <Show when={!state().openingPlace || state().canCancelOpening}><button type="button" class="favorites-picker__link" onClick={() => controller?.cancelOpening()}>Cancel opening</button></Show></p></Show>
        <Show when={selectedHeading()}>{section => <p class="favorites-picker__detail-line"><span>{section().name}</span><span>{section().count} {section().count === 1 ? "favorite" : "favorites"}, folded</span></p>}</Show>
        <Show when={explicit() ? selectedDestination()?.path : selectedRow()?.path}>{full => <p class="favorites-picker__detail-line" data-testid="favorites-detail">
          <span class="favorites-picker__full-path" tabIndex={0} aria-label="Selected full path">{displayPath(full())}</span>
          <Show when={!explicit() && selectedRow() && rowDetail(selectedRow()!)}>{detail => <span>{detail()}</span>}</Show></p>}</Show>
        <Show when={selectedPair()}>{pair => <p class="favorites-picker__detail-line" data-testid="favorites-detail">
          <span class="favorites-picker__full-path" tabIndex={0} aria-label="Pair destinations">{pairDestinations(pair(), false)}</span>
          <Show when={pairDetail(pair())}>{detail => <span>{detail()}</span>}</Show></p>}</Show>
        <div class="favorites-picker__actions">
          <button type="button" class="shell-overlay__btn" disabled={busy() || !context() || !currentDraft() || !store()?.mutations_available} onClick={() => void addCurrent()}>Add current folder</button>
          <button type="button" class="shell-overlay__btn" aria-label="More ways to add" aria-expanded={menu() === "add"} disabled={busy() || !context()}
            onClick={() => setMenu(open => open === "add" ? false : "add")}><Glyph path={phosphorPaths.caretDown} /></button>
          <button type="button" class="favorites-picker__link" disabled={busy()} onClick={() => void manage()}>Manage favorites</button>
          <span class="favorites-picker__open"><button type="button" class="shell-overlay__btn shell-overlay__btn--primary" disabled={!canOpen()} onClick={() => void activate()}>
            {selectedHeading() ? "Unfold" : selectedRow()?.switch_tab && !explicit() ? "Switch to tab" : "Open"}</button>
            <button type="button" class="shell-overlay__btn" aria-label="More folder actions" aria-expanded={menu() === "open"} disabled={busy() || !context()}
              onClick={() => setMenu(open => open === "open" ? false : "open")}><Glyph path={phosphorPaths.caretDown} /></button></span>
        </div>
        <Show when={menu() === "add"}><div ref={menuElement} class="favorites-picker__menu favorites-picker__menu--add" aria-label="Ways to add">
          <button type="button" disabled={busy() || !store()?.mutations_available || addReason() !== null} aria-describedby={addReason() ? "place-add-reason" : undefined}
            onClick={() => { setMenu(false); void addBothPanes(); }}>Add both panes as pair<Show when={bindings()?.add_both_panes}>{key => <> <kbd>{key()}</kbd></>}</Show></button>
          <Show when={addReason()}><p id="place-add-reason" class="favorites-picker__status" role="status">{addReason()}</p></Show>
        </div></Show>
        <Show when={menu() === "open"}><div ref={menuElement} class="favorites-picker__menu" aria-label="Folder actions">
          <For each={[["Copy", "Copy selection here…"], ["Move", "Move selection here…"]] as const}>{([operation, label]) =>
            <button type="button" disabled={busy() || state().loading || !!transferReason()} title={transferReason() ?? undefined}
              aria-describedby={transferReason() ? "picker-transfer-reason" : undefined}
              onClick={() => void transferHere(operation)}>{label} ({context()?.source.pane} pane)
              <Show when={operation === "Copy" ? bindings()?.copy_here : bindings()?.move_here}>{key => <> <kbd>{key()}</kbd></>}</Show></button>}</For>
          <Show when={transferReason()}><p id="picker-transfer-reason" class="favorites-picker__status" role="status">{transferReason()}</p></Show>
          <Show when={!explicit() && selectedRow() && isSuggestion(selectedRow()!)}><div class="favorites-picker__menu-group" role="group" aria-label="Suggestion actions">
            <button type="button" disabled={busy()} data-testid="forget-suggestion" onClick={() => void forgetSelected(false)}>Forget suggestion</button>
            <button type="button" disabled={busy()} data-testid="never-suggest" onClick={() => void forgetSelected(true)}>Never suggest this folder</button>
            <button type="button" disabled={busy() || !store()?.mutations_available} data-testid="promote-suggestion" onClick={() => void saveSelected()}>Add to favorites</button>
          </div></Show>
          <Show when={!explicit() && selectedRow() && !selectedRow()!.favorite_id && !selectedRow()!.project && !isSuggestion(selectedRow()!)}>
            <button type="button" disabled={busy() || !store()?.mutations_available} data-testid="add-favorite" onClick={() => void saveSelected()}>Add to favorites</button>
          </Show>
          <Show when={!explicit() && selectedGroup()?.eligible ? selectedGroup() : null}>{group =>
            <button type="button" disabled={busy()} aria-label={groupOpenLabel({ name: group().name ?? "", eligible: group().eligible }, context()?.source.pane ?? "left")}
              onClick={() => openGroupAsTabs(group())}>Open {group().name} as tabs ({group().eligible})</button>}</Show>
          <Show when={!explicit() && selectedRow()?.project && !selectedRow()?.favorite_id}>
            <button type="button" disabled={busy() || !store()?.mutations_available} onClick={() => void addProjectFavorite()}>Add to favorites</button>
          </Show>
          <Show when={!selectedHeading()}><Show when={selectedPair()} fallback={<>
            <For each={[["new_tab", "New tab"], ["other", "Other pane"], ["other_new_tab", "New tab in other pane"]] as const}>{([mode, label]) =>
              <button type="button" disabled={!canOpen()} onClick={() => void activate(mode)}>{label}</button>}</For>
            <Show when={existingTabs().length}><button type="button" disabled={!canOpen()} onClick={() => void activate("switch_tab")}>Switch to existing tab</button></Show>
            <button type="button" disabled={!canOpen()} onClick={() => void copyPath()}>{!explicit() && selectedRow()?.dynamic && !detailDestination(state().details?.folder) ? "Copy template" : "Copy path"}</button></>}>
            {pair => <For each={PAIR_MENU_ACTIONS}>{item => <button type="button" disabled={!canOpen()} aria-label={item.label + ", " + pairDestinations(pair(), item.options.swap)}
              onClick={() => void activatePair(item.options)}>{item.label}<span class="favorites-picker__menu-detail"> {pairDestinations(pair(), item.options.swap)}</span></button>}</For>}
          </Show></Show>
          <Show when={selectedFavorite()}>{favorite => <div class="favorites-picker__menu-group" role="group" aria-label="Favorite actions">
            <button type="button" disabled={busy()} onClick={() => void manage(favorite().id)}>Edit favorite…</button>
            <button type="button" disabled={busy()} onClick={() => void manage(favorite().id, true)}>Rename… <kbd>F2</kbd></button>
            <button type="button" disabled={busy() || !store()?.mutations_available} onClick={askRemove}>Remove favorite… <kbd>Del</kbd></button>
          </div>}</Show>
          <button type="button" onClick={() => { setRecentNotice(null); void controller?.clearRecent().then(setRecentNotice); }}>Clear recent folders</button>
          <button type="button" onClick={() => { close(); props.onLocations?.(context()!.source.pane); }}>Locations…</button>
          <button type="button" onClick={() => { void execute("hotlist.refresh").then(async () => { await controller?.refresh(); await refreshCurrent(); }).catch(error => setActionError(String(error))); }}>Reload favorites</button>
        </div></Show>
        <p class="favorites-picker__hints"><Show when={bindings()}>{keys => <><span>{keys().open} · Open</span><span>{keys().new_tab} · New tab</span><span>{keys().other} · Other pane</span></>}</Show><Show when={shortcuts()?.[0]}>{key => <span>{key()} · {nextView().label}</span>}</Show></p>
      </footer>
      </div>
    </dialog>
    <Show when={manager()}>{edit => <FavoritesManagerOverlay initialId={edit().id} initialDraft={edit().draft} context={context() ?? undefined}
      focusName={edit().focusName}
      onRegistryChange={props.onRegistryChange}
      onSaved={result => { setFeedback(result); setUnsavedFavorite(null); setPendingFavorite(null); setActionError(null); }}
      onClose={() => {
        setManager(null);
        if (managerOnly) { managerOnly = false; close(); return; }
        void controller?.refresh(); void refreshCurrent(); search?.focus();
      }} />}</Show>
    <Show when={remoteDraft()}>{draft => <AddNetworkLocationOverlay initialDraft={networkDraft(draft())} pane={context()?.source.pane}
      onSaved={savedConnection} onClose={() => { setRemoteDraft(null); search?.focus(); }} />}</Show>
    <Show when={reconnect()}>{connection => <AddNetworkLocationOverlay initialDraft={connection().draft} initialAttempt={connection().attempt}
      deferOpen onOpened={() => void retryOpen()} onClose={() => { setReconnect(null); search?.focus(); }} />}</Show>
  </>;
}
