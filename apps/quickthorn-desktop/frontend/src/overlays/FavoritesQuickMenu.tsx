import { displayPath } from "../nativePath";
import { createEffect, createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { Portal } from "solid-js/web";
import type { FolderOpenContext, FolderOpenMode, FolderOpenResult, FolderQuickMenuRow, FolderQuickMenuSection, FolderSearchSource, PaneSide } from "../generated/api";
import { clampContextMenuPosition } from "../context-menu/contextMenuGeometry";
import { chordFromEvent } from "../keys/chord";
import { FolderQuickMenuController, showProjectPlacesFile, type FolderQuickMenuState } from "./hotlist";
import type { FavoriteRelocationHandoff } from "./favoriteRelocation";
import { AddNetworkLocationOverlay } from "./AddNetworkLocationOverlay";
import { FavoritesManagerOverlay } from "./FavoritesManagerOverlay";
import { loadFolderConnectionOptions } from "./folderConnectionOptions";
import type { NetworkLocationDraft } from "./addNetworkLocation";
import { ProjectPlacesNotice } from "./projectPlaces";
import "../styles/favorites.css";

export interface FavoritesQuickMenuProps {
  onRegistryChange?: () => void;
  capture: Promise<FolderOpenContext>;
  origin: HTMLElement;
  anchor: () => Pick<DOMRect, "left" | "bottom"> | undefined;
  initialFocus: "first" | "last";
  onDismiss: (restoreFocus: boolean) => void;
  onMore: (context: FolderOpenContext, source?: FolderSearchSource) => void;
  onOpened: (pane: PaneSide) => void;
  onRelocation?: (handoff: FavoriteRelocationHandoff) => void;
}
function sectionName(section: FolderQuickMenuSection): string {
  return section.kind === "project" ? "Project · " + section.name : section.kind === "group" ? section.name : section.kind === "ungrouped" ? "Favorites" : section.kind === "recent" ? "Recent" : "Suggested";
}

export function FavoritesQuickMenu(props: FavoritesQuickMenuProps) {
  const [state, setState] = createSignal<FolderQuickMenuState>({ model: null, loading: true, opening: false, error: null, refusal: null, progress: null, favoriteId: null });
  const [position, setPosition] = createSignal({ left: 8, top: 8 });
  const [reconnect, setReconnect] = createSignal<{ draft: NetworkLocationDraft; attempt: number }>();
  const [repair, setRepair] = createSignal<string>();
  const [actionError, setActionError] = createSignal<string>();
  const [showingFile, setShowingFile] = createSignal(false);
  let menu!: HTMLDivElement, controller: FolderQuickMenuController | undefined;
  let showFileAbort: AbortController | undefined;
  let alive = true, acquiredFocus = false;
  const busy = () => state().opening || showingFile();
  const items = () => [...menu.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled)')]
    .filter(item => item.tagName === "SUMMARY" || !item.closest("details:not([open])"));

  function dismiss(restore: boolean) {
    const origin = props.origin;
    props.onDismiss(restore);
    if (restore) origin.focus();
  }
  function place() {
    const anchor = props.anchor();
    const size = menu.getBoundingClientRect();
    setPosition(clampContextMenuPosition({ anchor: { x: anchor?.left ?? 8, y: (anchor?.bottom ?? 4) + 4 },
      menu: { width: size.width, height: size.height }, viewport: { width: window.innerWidth, height: window.innerHeight }, inset: 8 }));
  }
  function focus(index: number) {
    const controls = items(); const next = controls[(index + controls.length) % controls.length];
    if (next) { acquiredFocus = true; next.focus(); next.scrollIntoView?.({ block: "nearest" }); }
  }
  function opened(result: FolderOpenResult | null | undefined) {
    if (result && alive) {
      const mode = controller!.activationMode;
      if (result.relocation) {
        if (props.onRelocation) {
          const handoff: FavoriteRelocationHandoff = { result, context: controller!.context, args: { id: result.relocation.favorite_id, context: controller!.context, mode } };
          // Capture the callback before dismissal disposes this component's owner.
          const adopt = props.onRelocation; dismiss(false); adopt(handoff);
        }
        return;
      }
      const pane = mode === "other" || mode === "other_new_tab" ? controller!.context.other.pane : controller!.context.source.pane;
      dismiss(false);
      props.onOpened(pane);
    }
  }
  async function activate(row: FolderQuickMenuRow, mode: FolderOpenMode = "current") {
    if (showingFile()) return;
    opened(await controller?.activate(row, mode));
  }
  async function retry() { if (!showingFile()) opened(await controller?.retry()); }
  async function connectionOptions() {
    const attempt = state().progress?.connection_attempt;
    if (attempt == null) return;
    try { const connection = await loadFolderConnectionOptions(attempt); if (alive) setReconnect(connection); }
    catch (error) { if (alive) setActionError(String(error)); }
  }
  function more(source?: FolderSearchSource) {
    if (controller && !busy()) {
      const context = controller.context; dismiss(false);
      if (source) props.onMore(context, source); else props.onMore(context);
    }
  }
  async function showProjectFile() {
    if (!controller || busy()) return;
    const context = controller.context, abort = new AbortController(); showFileAbort = abort; setShowingFile(true);
    try { await showProjectPlacesFile(context.source, abort.signal); if (alive) { dismiss(false); props.onOpened(context.source.pane); } }
    catch (error) { if (alive) setActionError(error instanceof Error ? error.message : String(error)); }
    finally { showFileAbort = undefined; if (alive) setShowingFile(false); }
  }
  function tab(event: KeyboardEvent) {
    // Restore the native starting point; the browser owns Tab/Shift+Tab order.
    event.stopPropagation(); dismiss(true);
  }
  function onKeyDown(event: KeyboardEvent) {
    event.stopPropagation();
    if (event.key === "Tab") { tab(event); return; }
    event.preventDefault();
    if (event.key === "Escape") { event.preventDefault(); dismiss(true); return; }
    if (showingFile()) return;
    if (event.isComposing) return;
    const controls = items(), index = controls.indexOf(document.activeElement as HTMLButtonElement);
    if (["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) {
      event.preventDefault(); focus(event.key === "Home" ? 0 : event.key === "End" ? controls.length - 1 : index + (event.key === "ArrowDown" ? 1 : -1)); return;
    }
    if (/^[1-9]$/.test(event.key) && !event.metaKey && !event.shiftKey
      && ((!event.ctrlKey && !event.altKey) || chordFromEvent(event) === state().model?.bindings.quick_key_modifier + "+" + event.key)) {
      event.preventDefault();
      if (!event.repeat) void controller?.activateSlot(Number(event.key)).then(opened);
      return;
    }
    const chord = chordFromEvent(event), bindings = state().model?.bindings;
    const mode: FolderOpenMode | undefined = chord === bindings?.new_tab ? "new_tab" : chord === bindings?.other ? "other" : undefined;
    const bareActivation = !event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey && (event.key === "Enter" || event.key === " ");
    if (bareActivation || mode || chord === bindings?.open) {
      event.preventDefault();
      if (event.repeat || busy()) return;
      const button = controls[index];
      if (button?.dataset.more) more(button.dataset.more === "project" ? "project" : undefined);
      else {
        const row = state().model?.sections.flatMap(section => section.rows).find(row => row.id === button?.dataset.rowId);
        if (row) void activate(row, mode);
        else button?.click();
      }
      return;
    }
    if (event.key.length === 1 && !/[0-9]/.test(event.key) && !event.ctrlKey && !event.altKey && !event.metaKey) {
      event.preventDefault();
      for (let offset = 1; offset <= controls.length; offset++) {
        const next = (index + offset) % controls.length;
        if (controls[next]?.dataset.label?.toLocaleLowerCase().startsWith(event.key.toLocaleLowerCase())) { focus(next); break; }
      }
    }
  }
  const layout = createMemo(() => JSON.stringify([state().model !== null, state().error, state().opening, state().progress?.connection_attempt, actionError()]));
  createEffect(() => { layout(); queueMicrotask(() => { if (alive && menu) place(); }); });
  onMount(() => {
    place(); menu.focus(); acquiredFocus = true;
    void props.capture.then(async context => {
      if (!alive) return;
      controller = new FolderQuickMenuController(context, setState);
      await controller.load();
      if (alive) { place(); focus(props.initialFocus === "last" ? items().length - 1 : 0); }
    }).catch(error => { if (alive) setState({ model: null, loading: false, opening: false, error: String(error), refusal: null, progress: null, favoriteId: null }); });
    const outside = (event: PointerEvent) => {
      if (reconnect() || repair()) return;
      if (event.target instanceof Node && menu.contains(event.target)) return;
      event.preventDefault(); event.stopImmediatePropagation();
      // Closing on press removes the popup before the browser generates click.
      // Keep a short-lived capture guard for that same pointer target.
      const target = event.target;
      const swallow = (click: MouseEvent) => {
        if (click.target === target) { click.preventDefault(); click.stopImmediatePropagation(); cleanup(); }
      };
      const cleanup = () => { document.removeEventListener("click", swallow, true); clearTimeout(timeout); };
      const timeout = setTimeout(cleanup, 1000);
      document.addEventListener("click", swallow, true);
      dismiss(false);
    };
    const focusOutside = () => { if (acquiredFocus && !reconnect() && !repair() && !menu.contains(document.activeElement)) dismiss(false); };
    const scroll = (event: Event) => { if (!reconnect() && !repair() && !menu.contains(event.target as Node)) dismiss(false); };
    document.addEventListener("pointerdown", outside, true);
    document.addEventListener("focusin", focusOutside);
    window.addEventListener("resize", place);
    window.addEventListener("scroll", scroll, true);
    onCleanup(() => {
      document.removeEventListener("pointerdown", outside, true); document.removeEventListener("focusin", focusOutside);
      window.removeEventListener("resize", place); window.removeEventListener("scroll", scroll, true);
    });
  });
  onCleanup(() => { alive = false; controller?.dispose(); showFileAbort?.abort(); });
  return <><Portal><div ref={menu} id="favorites-quick-menu" class="favorites-quick-menu" role="menu" tabindex="-1" aria-label="Favorites" aria-busy={state().loading || busy()}
    style={{ left: position().left + "px", top: position().top + "px" }} on:keydown={onKeyDown}>
    <Show when={state().loading}><p role="status">Loading favorites…</p></Show>
    <Show when={state().model}>{model => <>
      <ProjectPlacesNotice project={model().project} menu disabled={busy()} onShowFile={() => void showProjectFile()} />
      <Show when={model().store.kind === "empty"}><button type="button" role="menuitem" disabled>No favorites yet</button></Show>
      <Show when={model().store.kind === "unavailable"}><button type="button" role="menuitem" disabled>{model().store.kind === "unavailable" ? (model().store as { diagnostic: string }).diagnostic : ""}</button></Show>
      <For each={model().sections}>{(section, index) => <>
        <Show when={index() > 0 || model().store.kind !== "loaded"}><div role="separator" /></Show>
        <div role="group" aria-label={sectionName(section)}>
          <Show when={section.kind !== "ungrouped"}><div class="favorites-quick-menu__heading" aria-hidden="true">{sectionName(section)}</div></Show>
          <For each={section.rows}>{row => <button type="button" role="menuitem" tabindex="-1" data-row-id={row.id} data-label={row.name}
            aria-label={row.project ? [row.name, "Project place", row.project.relative_target, row.group, row.favorite_id ? "Favorite" : null].filter(Boolean).join(", ") : undefined}
            aria-keyshortcuts={row.quick_key == null ? undefined : String(row.quick_key)} aria-current={controller?.isCurrent(row) ? "location" : undefined}
            title={displayPath(row.path)} aria-description={displayPath(row.path) + (row.project ? ". Project root " + displayPath(row.project.project_root) : "") + (row.availability.kind === "repair" ? ". " + row.availability.reason : row.availability.kind === "connection_required" ? ". Connect on open" : "")}
            onClick={() => void activate(row)}>
            <span class="favorites-quick-menu__label">{row.name}</span><span class="favorites-quick-menu__path">{row.project ? row.project.relative_target + (row.group ? " · " + row.group : "") : displayPath(row.path)}</span>
            <Show when={row.project}><span class="favorites-quick-menu__keys">Project</span></Show>
            <span class="favorites-quick-menu__keys">{row.quick_key ?? ""} {(row.bindings ?? []).join(" / ")}</span>
          </button>}</For>
          <Show when={section.kind === "project" ? section : null}>{project => <>
            <p class="favorites-quick-menu__path">{project().rows.length} of {project().total} project places</p>
            <Show when={project().omitted > 0}><button type="button" role="menuitem" tabindex="-1" data-more="project" data-label="More project places" onClick={() => more("project")}>More project places… ({project().omitted} more)</button></Show>
          </>}</Show>
        </div>
      </>}</For>
      <Show when={state().opening}><p role="status">Opening folder…</p></Show>
      <Show when={showingFile()}><p role="status">Opening places file…</p></Show>
      <Show when={state().error || actionError()}><p role="alert">{actionError() ?? state().error}</p></Show>
      <Show when={state().progress?.connection_attempt != null}><button type="button" role="menuitem" tabindex="-1" data-label="Connection options" onClick={() => void connectionOptions()}>Connection options…</button></Show>
      <Show when={state().refusal && !state().opening}>
        <button type="button" role="menuitem" tabindex="-1" data-label="Retry opening" onClick={() => void retry()}>Retry opening</button>
        <Show when={state().favoriteId && state().refusal?.kind !== "FavoriteNotFound" && state().refusal?.kind !== "FolderTargetStale"}>
          <button type="button" role="menuitem" tabindex="-1" data-label="Repair favorite" onClick={() => setRepair(state().favoriteId!)}>Repair favorite…</button>
        </Show>
      </Show>
      <div role="separator" />
      <button type="button" role="menuitem" tabindex="-1" data-more="true" data-label="More" onClick={() => more()}>More…{model().favorites_omitted ? ` (${model().favorites_omitted} more favorites)` : ""}</button>
    </>}</Show>
    <Show when={!state().model && state().error}><p role="alert">{state().error}</p></Show>
  </div></Portal>
    <Show when={reconnect()}>{connection => <AddNetworkLocationOverlay initialDraft={connection().draft} initialAttempt={connection().attempt} deferOpen
      onOpened={() => { setReconnect(undefined); if (!state().opening) void retry(); }} onClose={() => { setReconnect(undefined); focus(0); }} />}</Show>
    <Show when={repair()}>{id => <FavoritesManagerOverlay initialId={id()} context={controller?.context}
      onRegistryChange={props.onRegistryChange}
      onClose={() => { setRepair(undefined); focus(0); }} />}</Show>
  </>;
}
