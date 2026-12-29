import { displayPath } from "../nativePath";
import { createEffect, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { query } from "../api";
import { onFavoritesInvalidated } from "../events";
import type { ConnectionInfo, FavoriteGroup, FolderOpenContext, HotlistEntry } from "../generated/api";
import type { FavoriteMutationResult } from "../generated/api";
import { closeShellDialog, restoreDialogFocus } from "./dialog";
import { trapTabFocus } from "./focusTrap";
import { folderDisplayPath } from "./folderPicker";
import { FavoritesManagerController, groupMove, placeErrorPart, type DraftTargetDetail, type FavoriteDraft, type FavoriteSideDraft, type FavoritesManagerState, type ViewDraft } from "./favoritesManager";
import { FavoriteShortcutField } from "./FavoriteShortcutField";
import { DynamicDraftDetail } from "./DynamicDraftDetail";
import { dynamicError } from "./dynamicTarget";
import { FavoritesInterchangeOverlay } from "./FavoritesInterchangeOverlay";
import { recordedHealthLabel, recordedIdentityLabel } from "./favoriteObservations";

export interface FavoritesManagerOverlayProps {
  initialId?: string;
  initialDraft?: Partial<FavoriteDraft>;
  context?: FolderOpenContext;
  onClose: () => void;
  onSaved?: (result: FavoriteMutationResult) => void;
  onRegistryChange?: () => void;
  /** Rename: focus and select the Name field once the favorite loads. */
  focusName?: boolean;
}

export function FavoritesManagerOverlay(props: FavoritesManagerOverlayProps) {
  const [tick, setTick] = createSignal(0);
  const [filter, setFilter] = createSignal("");
  const [groupsOpen, setGroupsOpen] = createSignal(false);
  const [interchange, setInterchange] = createSignal<"import" | "export" | null>(null);
  let interchangeOrigin: HTMLElement | null = null;
  function openInterchange(mode: "import" | "export", origin: HTMLElement) { interchangeOrigin = origin; setInterchange(mode); }
  function closeInterchange() { setInterchange(null); queueMicrotask(() => interchangeOrigin?.focus()); }
  const [connections, setConnections] = createSignal<ConnectionInfo[]>([]);
  const [connectionError, setConnectionError] = createSignal<string | null>(null);
  const [compact, setCompact] = createSignal(false);
  const [shortcutBusy, setShortcutBusy] = createSignal(false);
  let dialog: HTMLDialogElement | undefined, search: HTMLInputElement | undefined;
  let discardPrompt: HTMLDivElement | undefined, discardOrigin: HTMLElement | null = null;
  let showingDiscard = false;
  let dragged: string | null = null;
  const controller = new FavoritesManagerController(() => setTick(value => value + 1), () => closeShellDialog(dialog), props.context);
  const state = () => { tick(); return controller.snapshot(); };
  const draft = () => state().draft!;
  const errorFor = (field: string) => state().errorField === field;
  const editable = () => !state().busy && !shortcutBusy() && state().metadata?.mutations_available !== false;
  // Save, Add path, Move and Remove disable themselves while they run, which
  // drops focus to the page body. When the action settles, Add path gets the
  // new entry's Name field and anything else the list search (FV1).
  let wasBusy = false, nameNext = false;
  createEffect(() => {
    const busy = state().busy;
    if (wasBusy && !busy) {
      const toName = nameNext;
      nameNext = false;
      queueMicrotask(() => restoreDialogFocus(dialog, () =>
        (toName ? dialog?.querySelector<HTMLElement>("#favorite-name") : null) ?? search));
    }
    wasBusy = busy;
  });
  let reportedRevision: string | undefined;
  createEffect(() => {
    const result = state().feedback;
    if (result?.record_id && result.revision !== reportedRevision) {
      reportedRevision = result.revision; props.onSaved?.(result);
    }
  });
  createEffect(() => {
    const pending = state().pending !== null;
    if (pending && !showingDiscard) {
      discardOrigin = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      queueMicrotask(() => discardPrompt?.querySelector("button")?.focus());
    } else if (!pending && showingDiscard) queueMicrotask(() => discardOrigin?.focus());
    showingDiscard = pending;
  });
  onMount(() => {
    dialog?.showModal(); search?.focus();
    const resize = new ResizeObserver(() => {
      if (dialog) setCompact(dialog.clientWidth < 44 * parseFloat(getComputedStyle(document.documentElement).fontSize));
    });
    if (dialog) resize.observe(dialog);
    onCleanup(() => resize.disconnect());
    if (props.initialDraft) void controller.initializeDraft(props.initialDraft);
    else void controller.initialize(props.initialId).then(() => {
      if (!props.focusName) return;
      const name = dialog?.querySelector<HTMLInputElement>("#favorite-name");
      name?.focus(); name?.select();
    });
    let alive = true, unlisten: (() => void) | undefined;
    void onFavoritesInvalidated(() => void controller.invalidate())
      .then(stop => { if (alive) unlisten = stop; else stop(); }).catch(() => {});
    onCleanup(() => { alive = false; unlisten?.(); });
    void query("Connections").then(result => {
      if ("Connections" in result) setConnections(result.Connections);
    }).catch(error => setConnectionError(error instanceof Error ? error.message : String(error)));
  });
  onCleanup(() => controller.dispose());
  function edit(field: keyof FavoriteDraft, value: string) { controller.edit({ [field]: value }); }
  function selectRelative(delta: number) {
    const rows = state().page?.entries ?? [];
    const index = rows.findIndex(row => row.id === state().original?.id);
    const row = rows[Math.max(0, Math.min(rows.length - 1, index + delta))];
    if (row) void controller.select(row.id);
  }
  function keys(event: KeyboardEvent) {
    event.stopPropagation();
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "Escape") { event.preventDefault(); if (shortcutBusy()) return; if (state().pending) controller.keepEditing(); else controller.requestClose(); return; }
    if (event.ctrlKey && event.key === "Enter") { event.preventDefault(); void controller.save(); return; }
    if (event.target === search && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
      event.preventDefault(); selectRelative(event.key === "ArrowDown" ? 1 : -1);
    } else if (event.altKey && (event.key === "ArrowUp" || event.key === "ArrowDown") && !(event.target instanceof HTMLInputElement)) {
      event.preventDefault(); void controller.move(event.key === "ArrowUp" ? -1 : 1);
    } else trapTabFocus(state().pending ? discardPrompt : dialog, event);
  }
  return <>
    <dialog ref={dialog} class="shell-overlay favorites-manager" classList={{ "favorites-manager--compact": compact() }} aria-labelledby="favorite-manager-title" data-testid="favorites-manager"
      onClose={props.onClose} onKeyDown={keys} onCancel={event => { event.preventDefault(); if (shortcutBusy()) return; if (state().pending) controller.keepEditing(); else controller.requestClose(); }}>
      <header class="shell-overlay__header"><h2 class="shell-overlay__title" id="favorite-manager-title">Manage favorites</h2>
        <p class="shell-overlay__hint">Change saved places. Folder names and contents stay as they are.</p></header>
      <Show when={state().pending}><div ref={discardPrompt} class="favorites-manager__discard" role="alertdialog" aria-modal="true" aria-label="Unsaved favorite changes">
        <p>Save this draft before continuing?</p>
        <button type="button" class="shell-overlay__btn shell-overlay__btn--primary" disabled={state().busy || !controller.canSave()} onClick={() => void controller.save().then(saved => { if (saved) void controller.discard(); })}>Save and continue</button>
        <button type="button" class="shell-overlay__btn" onClick={() => void controller.discard()}>Discard changes</button>
        <button type="button" class="shell-overlay__btn" onClick={() => controller.keepEditing()}>Keep editing</button>
      </div></Show>
      <div class="favorites-manager__body" inert={state().pending !== null}>
        <aside class="favorites-manager__list" inert={shortcutBusy()}>
          <input ref={search} type="search" class="shell-overlay__filter" aria-label="Search saved favorites" placeholder="Search saved favorites"
            value={filter()} role="combobox" aria-controls="favorite-manager-list" aria-expanded="true"
            aria-activedescendant={state().page?.entries.some(entry => entry.id === state().original?.id) ? "manager-favorite-" + state().original!.id : undefined}
            onInput={event => { setFilter(event.currentTarget.value); void controller.search(event.currentTarget.value); }} />
          <ul id="favorite-manager-list" role="listbox" aria-label="Saved favorites">
            <For each={state().page?.entries ?? []}>{row => <li id={"manager-favorite-" + row.id} class="favorites-picker__row" role="option"
              aria-label={rowLabel(row)}
              aria-selected={row.id === state().original?.id} classList={{ "favorites-picker__row--selected": row.id === state().original?.id }}
              draggable={editable() && !state().dirty} title={row.kind === "pair" && row.pair ? displayPath(row.pair.left.path) + " → " + displayPath(row.pair.right.path) : displayPath(row.path)} onClick={() => void controller.select(row.id)}
              onDragStart={event => { dragged = row.id; event.dataTransfer?.setData("text/plain", dragged); }}
              onDragOver={event => { if (dragged && dragged !== row.id) event.preventDefault(); }}
              onDrop={event => { event.preventDefault(); if (dragged && dragged !== row.id) void controller.reorder(dragged, row.id); dragged = null; }}
              onDragEnd={() => { dragged = null; }}>
              <span class="favorites-picker__identity"><span class="favorites-picker__name">{row.name}</span>
                <Show when={row.kind === "pair" ? row.pair : null} fallback={<span class="favorites-picker__path">{folderDisplayPath(row.path)}</span>}>{sides => <>
                  <span class="favorites-picker__path"><span class="favorites-picker__side">Left</span> {folderDisplayPath(sides().left.path)}</span>
                  <span class="favorites-picker__path"><span class="favorites-picker__side">Right</span> {folderDisplayPath(sides().right.path)}</span></>}</Show>
                <Show when={recordedHealthLabel(row.health)}>{label => <span class="favorites-picker__preset">{label()}</span>}</Show></span>
            </li>}</For>
          </ul>
          <Show when={state().page?.entries.length === 0}><p class="favorites-picker__empty">{filter() ? "No matching favorites." : "No favorites saved yet."}</p></Show>
          <Show when={state().page && state().page!.total > 50}><div class="favorites-picker__paging">
            <button type="button" disabled={state().busy || !state().page?.offset} onClick={() => void controller.search(filter(), Math.max(0, state().page!.offset - 50))}>Previous</button>
            <span>{state().page!.offset + 1}–{state().page!.offset + state().page!.entries.length} of {state().page!.total}</span>
            <button type="button" disabled={state().busy || state().page!.offset + state().page!.entries.length >= state().page!.total} onClick={() => void controller.search(filter(), state().page!.offset + 50)}>Next</button>
          </div></Show>
          <button type="button" class="shell-overlay__btn" disabled={!editable()} onClick={() => { nameNext = true; void controller.addPath(); }}>Add path</button>
          <button type="button" class="favorites-picker__link" disabled={!editable() || state().dirty} onClick={() => setGroupsOpen(true)}>Manage groups</button>
          <button type="button" class="shell-overlay__btn" disabled={!editable() || state().dirty} onClick={event => openInterchange("import", event.currentTarget)}>Import…</button>
          <button type="button" class="shell-overlay__btn" disabled={state().busy || state().dirty} onClick={event => openInterchange("export", event.currentTarget)}>Export…</button>
        </aside>
        <form id="favorite-manager-form" class="favorites-manager__editor" onSubmit={event => { event.preventDefault(); void controller.save(); }}>
          <Show when={state().original}>{entry => <div class="favorites-manager__help" role="group" aria-label="Recorded favorite observations">
            <Show when={recordedHealthLabel(entry().health)}>{label => <p>{label()}</p>}</Show>
            <Show when={recordedIdentityLabel(entry().identity, entry())}>{label => <p>{label()}</p>}</Show>
          </div>}</Show>
          <Show when={state().draft}>
            {/* What most edits touch comes first: Name, Path, Group, Quick key.
                Kind, target type, folder type and view presets sit under
                Advanced (UX-17, FV3). */}
            <fieldset disabled={!editable()} class="favorites-manager__fields">
              <label for="favorite-name">Name<input id="favorite-name" data-testid="favorite-name" value={draft().name} aria-invalid={errorFor("name")}
                aria-describedby={errorFor("name") ? "favorite-manager-error" : undefined} onInput={event => edit("name", event.currentTarget.value)} /></label>
              <Show when={draft().kind === "pair"} fallback={
                <SideTargetFields prefix="favorite" side={draft()} error={placeErrorPart(draft(), state().errorField, state().error)?.side === "primary" ? placeErrorPart(draft(), state().errorField, state().error)!.part : null}
                  detail={state().dynamicDetails?.primary} onShow={() => void controller.preview("primary", true)} onCancel={() => controller.cancelPreview("primary")}
                  errorFor={errorFor} connections={connections()} connectionError={connectionError()} patch={patch => controller.edit(patch)} />}>
                <fieldset class="favorites-manager__side"><legend>Left target</legend>
                  <SideTargetFields prefix="favorite-left" side={draft()} error={placeErrorPart(draft(), state().errorField, state().error)?.side === "primary" ? placeErrorPart(draft(), state().errorField, state().error)!.part : null}
                    detail={state().dynamicDetails?.primary} onShow={() => void controller.preview("primary", true)} onCancel={() => controller.cancelPreview("primary")}
                    errorFor={errorFor} connections={connections()} connectionError={connectionError()} patch={patch => controller.edit(patch)} />
                </fieldset>
                <button type="button" class="shell-overlay__btn favorites-manager__swap" onClick={() => controller.swapSides()}>Swap sides</button>
                <fieldset class="favorites-manager__side"><legend>Right target</legend>
                  <SideTargetFields prefix="favorite-right" side={draft().right} error={placeErrorPart(draft(), state().errorField, state().error)?.side === "right" ? placeErrorPart(draft(), state().errorField, state().error)!.part : null}
                    detail={state().dynamicDetails?.right} onShow={() => void controller.preview("right", true)} onCancel={() => controller.cancelPreview("right")}
                    errorFor={() => false} connections={connections()} connectionError={null} patch={patch => controller.edit({ right: { ...draft().right, ...patch } })} />
                </fieldset>
              </Show>
              <Show when={unresolvedLegacy(state().original)}><p class="favorites-manager__help" role="status">
                This older favorite needs a new folder path or a saved connection.</p></Show>
              <label for="favorite-group">Group<select id="favorite-group" value={draft().groupId} onChange={event => edit("groupId", event.currentTarget.value)}>
                <option value="">Ungrouped</option><For each={state().metadata?.groups ?? []}>{group => <option value={group.id}>{group.name}</option>}</For>
              </select></label>
              <label for="favorite-quick-key">Quick key<select id="favorite-quick-key" value={draft().quickKey} aria-invalid={errorFor("quick_key")}
                aria-describedby="favorite-quick-key-help" onChange={event => edit("quickKey", event.currentTarget.value)}>
                <option value="">Unassigned</option><For each={[1, 2, 3, 4, 5, 6, 7, 8, 9]}>{slot => <option value={slot}>Alt+{slot}</option>}</For>
              </select></label><p class="favorites-manager__help" id="favorite-quick-key-help">Works inside Favorites menus and the picker, independent of the current filter. A keyboard shortcut below works across the workspace.</p>
              <label for="favorite-alias">Alias<input id="favorite-alias" value={draft().alias} aria-invalid={errorFor("alias")}
                aria-describedby={errorFor("alias") ? "favorite-manager-error" : undefined} placeholder="Optional short search name" onInput={event => edit("alias", event.currentTarget.value)} /></label>
            </fieldset>
            <FavoriteShortcutField favoriteId={state().original?.id ?? null} name={state().original?.name ?? "new favorite"}
              bindings={state().original?.bindings} disabled={state().busy || state().pending !== null} onBusyChange={setShortcutBusy}
              onWritten={async () => { props.onRegistryChange?.(); await controller.refreshShortcutBindings(); }} />
            <details class="favorites-manager__advanced" data-testid="favorite-advanced" open={advancedNeeded(draft())}>
              <summary>Advanced</summary>
              <fieldset disabled={!editable()} class="favorites-manager__fields">
                <label for="favorite-kind">Kind<select id="favorite-kind" value={draft().kind} disabled={!!draft().id}
                  onChange={event => controller.edit({ kind: event.currentTarget.value as FavoriteDraft["kind"] })}>
                  <option value="folder">Folder</option><option value="pair">Pair</option>
                </select></label>
                <Show when={draft().kind === "pair"} fallback={
                  <SideAdvancedFields prefix="favorite" side={draft()} legend="View preset" error={placeErrorPart(draft(), state().errorField, state().error)?.side === "primary" ? placeErrorPart(draft(), state().errorField, state().error)!.part : null}
                    patch={patch => controller.edit(patch)} />}>
                  <fieldset class="favorites-manager__side"><legend>Left target</legend>
                    <SideAdvancedFields prefix="favorite-left" side={draft()} legend="Left view preset" error={placeErrorPart(draft(), state().errorField, state().error)?.side === "primary" ? placeErrorPart(draft(), state().errorField, state().error)!.part : null}
                      patch={patch => controller.edit(patch)} />
                  </fieldset>
                  <fieldset class="favorites-manager__side"><legend>Right target</legend>
                    <SideAdvancedFields prefix="favorite-right" side={draft().right} legend="Right view preset" error={placeErrorPart(draft(), state().errorField, state().error)?.side === "right" ? placeErrorPart(draft(), state().errorField, state().error)!.part : null}
                      patch={patch => controller.edit({ right: { ...draft().right, ...patch } })} />
                  </fieldset>
                </Show>
              </fieldset>
              <button type="button" class="favorites-picker__link" disabled={state().busy} onClick={() => void controller.reloadKeepingDraft()}>Reload</button>
            </details>
          </Show>
          <Show when={state().dirty && state().original}><details class="favorites-manager__saved"><summary>Saved version</summary>
            <p>{state().original?.name}</p>
            <Show when={state().original?.kind === "pair" ? state().original?.pair : null} fallback={<p>{displayPath(state().original?.path ?? "")}</p>}>{sides =>
              <><p>Left: {displayPath(sides().left.path)}</p><p>Right: {displayPath(sides().right.path)}</p></>}</Show><p>Alias: {state().original?.alias || "Unassigned"}</p>
          </details></Show>
        </form>
      </div>
      <footer class="favorites-manager__footer" inert={state().pending !== null}>
        <Show when={state().metadata?.diagnostic}><p class="shell-overlay__error" role="alert">{state().metadata?.diagnostic}</p></Show>
        <Show when={state().error}><p id="favorite-manager-error" class="shell-overlay__error" role="alert" data-testid="favorite-manager-error">{state().error}</p></Show>
        <Show when={state().feedback && !state().dirty && !state().error}><p class="favorites-picker__feedback" role="status">{state().feedbackNotice ?? (state().feedback?.changed ? "Saved favorite change." : "Already saved.")}
          <Show when={state().feedback?.undo_token}><button type="button" class="favorites-picker__link" disabled={state().busy || state().dirty} onClick={() => void controller.undo()}>Undo</button></Show></p></Show>
        {/* Fixed footer: record and edit actions stay visible however long
            the form grows (UX-17, FV3). */}
        <div class="favorites-manager__footer-actions">
          <Show when={state().original}><span class="favorites-manager__record-actions">
            <button type="button" class="shell-overlay__btn" disabled={!editable() || state().dirty || !state().metadata?.offset} onClick={() => void controller.move(-1)}>Move up</button>
            <button type="button" class="shell-overlay__btn" disabled={!editable() || state().dirty || !state().metadata || state().metadata!.offset + 1 >= state().metadata!.total} onClick={() => void controller.move(1)}>Move down</button>
            <button type="button" class="favorites-picker__link" disabled={!editable() || state().dirty} onClick={() => void controller.remove()}>Remove favorite</button>
          </span></Show>
          <span class="favorites-manager__edit-actions">
            <Show when={state().draft}>
              <button type="button" class="shell-overlay__btn" disabled={!editable()} onClick={() => void controller.discard()}>Cancel edits</button>
              <button type="submit" form="favorite-manager-form" class="shell-overlay__btn shell-overlay__btn--primary" data-testid="favorite-save" disabled={!editable() || !state().dirty || !controller.canSave()}>Save</button>
            </Show>
            <button type="button" class="shell-overlay__btn" disabled={state().busy || shortcutBusy()} onClick={() => controller.requestClose()}>Close</button>
          </span>
        </div>
      </footer>
    </dialog>
    <Show when={groupsOpen()}><FavoriteGroupsOverlay groups={() => state().metadata?.groups ?? []} state={state} controller={controller}
      onClose={() => setGroupsOpen(false)} /></Show>
    <Show when={interchange()}>{mode => <FavoritesInterchangeOverlay mode={mode()} manager={controller} onClose={closeInterchange} />}</Show>
  </>;
}

function rowLabel(row: HotlistEntry): string {
  const name = row.kind === "pair" && row.pair ? `Pair, ${row.name}, Left: ${displayPath(row.pair.left.path)}, Right: ${displayPath(row.pair.right.path)}` : row.name + ", " + displayPath(row.path);
  return [name, recordedHealthLabel(row.health)].filter(Boolean).join(", ");
}
function unresolvedLegacy(entry: HotlistEntry | null): boolean {
  return entry?.kind === "pair" && entry.pair
    ? [entry.pair.left.target, entry.pair.right.target].some(target => target.kind === "unresolved_legacy")
    : entry?.target.kind === "unresolved_legacy";
}

const SORT_OPTIONS = [["name", "Name"], ["ext", "Extension"], ["size", "Size"], ["mtime", "Modified"]] as const;

/** Advanced opens by itself when the draft already uses a non-default target. */
function advancedNeeded(draft: FavoriteDraft): boolean {
  const unusual = (side: FavoriteSideDraft) => side.targetType === "dynamic" || side.targetKind === "saved_connection";
  return unusual(draft) || (draft.kind === "pair" && unusual(draft.right));
}

/** Where one place target points: a folder path (or template), or a saved connection's folder. */
function SideTargetFields(props: {
  prefix: string; side: FavoriteSideDraft; error: "filter" | "target" | null;
  errorFor: (field: string) => boolean; connections: ConnectionInfo[]; connectionError: string | null;
  patch: (patch: Partial<FavoriteSideDraft>) => void;
  detail?: DraftTargetDetail; onShow: () => void; onCancel: () => void;
}) {
  const id = (name: string) => `${props.prefix}-${name}`;
  const target = () => { const cause = dynamicError(props.detail?.detail.error); return props.error === "target" || cause?.kind === "invalid_template" || cause?.kind === "local_only_token"; };
  return <>
    <Show when={props.side.targetKind === "path"} fallback={<>
      <label for={id("connection")}>Saved connection<select id={id("connection")} value={props.side.connectionId} aria-invalid={target() || props.errorFor("connection_id")}
        onChange={event => props.patch({ connectionId: event.currentTarget.value })}>
        <option value="">Choose a saved connection</option>
        <Show when={props.side.connectionId && !props.connections.some(connection => connection.id === props.side.connectionId)}>
          <option value={props.side.connectionId}>Missing saved connection — choose another</option>
        </Show>
        <For each={props.connections}>{connection => <option value={connection.id}>{connection.nickname} · {connection.host}</option>}</For>
      </select></label>
      <label for={id("relative-path")}>Folder within connection<input id={id("relative-path")} value={props.side.relativePath}
        aria-invalid={target() || props.errorFor("relative_path")} aria-describedby={props.side.targetType === "dynamic" ? id("dynamic-error") : undefined} placeholder="Leave empty for the starting folder" onInput={event => props.patch({ relativePath: event.currentTarget.value })} /></label>
      <Show when={props.connectionError}><p class="shell-overlay__error">{props.connectionError}</p></Show>
    </>}>
      <label for={id("path")}>Folder path<input id={id("path")} data-testid={id("path")} value={props.side.path}
        aria-invalid={target() || props.errorFor("path") || props.errorFor("target")} aria-describedby={props.side.targetType === "dynamic" ? id("dynamic-error") : target() ? "favorite-manager-error" : id("path-help")}
        onInput={event => props.patch({ path: event.currentTarget.value })} /></label>
      <p class="favorites-manager__help" id={id("path-help")}>{props.side.targetType === "dynamic" ? "Enter a template; core shows the canonical form and preview below." : "Use a full path or an explicit relative path such as ../projects."}</p>
    </Show>
    <Show when={props.side.targetType === "dynamic"}><DynamicDraftDetail prefix={props.prefix} side={props.side} detail={props.detail} patch={props.patch} onShow={props.onShow} onCancel={props.onCancel} /></Show>
  </>;
}

/** How one place target is stored, and the view it arrives with (under Advanced). */
function SideAdvancedFields(props: {
  prefix: string; side: FavoriteSideDraft; legend: string; error: "filter" | "target" | null;
  patch: (patch: Partial<FavoriteSideDraft>) => void;
}) {
  const id = (name: string) => `${props.prefix}-${name}`;
  const view = (patch: Partial<ViewDraft>) => props.patch({ view: { ...props.side.view, ...patch } });
  return <>
    <label for={id("target-type")}>Target type<select id={id("target-type")} value={props.side.targetType ?? "folder"}
      onChange={event => props.patch({ targetType: event.currentTarget.value as "folder" | "dynamic" })}>
      <option value="folder">Folder</option><option value="dynamic">Dynamic</option>
    </select></label>
    <label for={id("target-kind")}>Folder type<select id={id("target-kind")} value={props.side.targetKind}
      onChange={event => props.patch({ targetKind: event.currentTarget.value as FavoriteSideDraft["targetKind"] })}>
      <option value="path">Folder path</option><option value="saved_connection">Saved connection</option>
    </select></label>
    <fieldset class="favorites-manager__preset"><legend>{props.legend}</legend>
      <label for={id("sort")}>Sort<select id={id("sort")} value={props.side.view.sortKey} onChange={event => view({ sortKey: event.currentTarget.value as ViewDraft["sortKey"] })}>
        <option value="">Keep</option><For each={SORT_OPTIONS}>{([key, label]) => <option value={key}>{label}</option>}</For>
      </select></label>
      <label for={id("sort-direction")}>Sort direction<select id={id("sort-direction")} value={props.side.view.sortDirection} disabled={!props.side.view.sortKey}
        onChange={event => view({ sortDirection: event.currentTarget.value as ViewDraft["sortDirection"] })}>
        <option value="asc">Ascending</option><option value="desc">Descending</option>
      </select></label>
      <label for={id("filter")}>Filter text<input id={id("filter")} value={props.side.view.filter} aria-invalid={props.error === "filter"}
        aria-describedby={props.error === "filter" ? "favorite-manager-error" : undefined} placeholder="Keep the current filter" onInput={event => view({ filter: event.currentTarget.value })} /></label>
      <label for={id("hidden")}>Hidden files<select id={id("hidden")} value={props.side.view.hidden} onChange={event => view({ hidden: event.currentTarget.value as ViewDraft["hidden"] })}>
        <option value="">Keep</option><option value="show">Show</option><option value="hide">Hide</option>
      </select></label>
      <label for={id("cursor")}>Cursor<select id={id("cursor")} value={props.side.view.landing} onChange={event => view({ landing: event.currentTarget.value as ViewDraft["landing"] })}>
        <option value="">Keep</option><option value="newest-file">Newest file</option>
      </select></label>
    </fieldset>
  </>;
}

function FavoriteGroupsOverlay(props: { groups: () => FavoriteGroup[]; state: () => FavoritesManagerState; controller: FavoritesManagerController; onClose: () => void }) {
  const [selected, setSelected] = createSignal<FavoriteGroup | null>(null);
  const [name, setName] = createSignal("");
  const [revision, setRevision] = createSignal(props.state().metadata?.revision ?? "");
  const [saveError, setSaveError] = createSignal<Pick<FavoritesManagerState, "error" | "errorField"> | null>(null);
  const [pending, setPending] = createSignal<{ id?: string; close?: boolean } | null>(null);
  let dialog: HTMLDialogElement | undefined, discardPrompt: HTMLDivElement | undefined;
  let discardOrigin: HTMLElement | null = null, showingDiscard = false;
  const dirty = () => name() !== (selected()?.name ?? "");
  const state = props.state;
  const error = () => saveError() ?? state();
  function choose(id?: string) { const group = props.groups().find(group => group.id === id) ?? null; setSelected(group); setName(group?.name ?? ""); setRevision(state().metadata?.revision ?? ""); setSaveError(null); }
  function request(id?: string, close = false) { if (dirty()) setPending({ id, close }); else if (close) closeShellDialog(dialog); else choose(id); }
  createEffect(() => {
    if (pending() && !showingDiscard) {
      discardOrigin = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      queueMicrotask(() => discardPrompt?.querySelector("button")?.focus());
    } else if (!pending() && showingDiscard) queueMicrotask(() => discardOrigin?.focus());
    showingDiscard = pending() !== null;
  });
  onMount(() => { dialog?.showModal(); queueMicrotask(() => dialog?.querySelector<HTMLInputElement>("input")?.focus()); });
  return <dialog ref={dialog} class="shell-overlay favorite-groups" aria-labelledby="favorite-groups-title" onClose={props.onClose}
    onKeyDown={event => { event.stopPropagation(); if (event.isComposing || event.keyCode === 229) return; trapTabFocus(pending() ? discardPrompt : dialog, event); if (event.key === "Escape") { event.preventDefault(); if (pending()) setPending(null); else request(undefined, true); } }}
    onCancel={event => { event.preventDefault(); request(undefined, true); }}>
    <header class="shell-overlay__header"><h2 id="favorite-groups-title" class="shell-overlay__title">Favorite groups</h2>
      <p class="shell-overlay__hint">Removing a group moves its favorites to Ungrouped.</p></header>
    <div class="shell-overlay__body">
      <Show when={pending()}><div ref={discardPrompt} role="alertdialog" aria-modal="true" aria-label="Unsaved group changes"><p>Discard the group name changes?</p>
        <button type="button" class="shell-overlay__btn" onClick={() => { const next = pending()!; setPending(null); if (next.close) closeShellDialog(dialog); else choose(next.id); }}>Discard changes</button>
        <button type="button" class="shell-overlay__btn" onClick={() => setPending(null)}>Keep editing</button></div></Show>
      <div class="favorites-manager__group-list" inert={pending() !== null}><For each={props.groups()}>{group =>
        <button type="button" aria-pressed={group.id === selected()?.id} onClick={() => request(group.id)}>{group.name}</button>
      }</For><button type="button" onClick={() => request()}>New group</button></div>
      <form inert={pending() !== null} onSubmit={event => { event.preventDefault(); void props.controller.group({ kind: "save_group", group: { id: selected()?.id ?? "", name: name() } }, revision()).then(saved => { if (saved) choose(); else setSaveError({ error: state().error, errorField: state().errorField }); }); }}>
        <label for="favorite-group-name">Group name<input id="favorite-group-name" value={name()} aria-invalid={error().errorField === "group"} aria-describedby={error().errorField === "group" ? "favorite-group-error" : undefined} onInput={event => setName(event.currentTarget.value)} /></label>
        <button type="submit" class="shell-overlay__btn" disabled={state().busy || !dirty()}>Save group</button>
      </form>
      <Show when={selected()}>{group => <div class="favorites-manager__record-actions" inert={pending() !== null}>
        <For each={[-1, 1] as const}>{delta => <button type="button" class="shell-overlay__btn" disabled={dirty() || !groupMove(props.groups(), group().id, delta)}
          onClick={() => { const mutation = groupMove(props.groups(), group().id, delta); if (mutation) void props.controller.group(mutation, revision()).then(saved => { if (saved) choose(group().id); }); }}>{delta < 0 ? "Move up" : "Move down"}</button>}</For>
        <button type="button" class="favorites-picker__link" disabled={dirty()} onClick={() => void props.controller.group({ kind: "remove_group", id: group().id }, revision()).then(saved => { if (saved) choose(); })}>Remove group</button>
      </div>}</Show>
      <Show when={error().error}><p id="favorite-group-error" class="shell-overlay__error" role="alert">{error().error}</p></Show>
    </div>
    <div class="shell-overlay__actions" inert={pending() !== null}><button type="button" class="shell-overlay__btn" onClick={() => request(undefined, true)}>Close</button></div>
  </dialog>;
}
