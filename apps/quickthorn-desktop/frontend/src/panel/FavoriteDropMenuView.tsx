import { displayPath } from "../nativePath";
import { createEffect, createMemo, createSignal, For, on, onCleanup, Show } from "solid-js";
import { clampFavoriteDropMenu, type FavoriteDropMenuController, type FavoriteDropMenuSnapshot } from "./favoriteDropMenu";

/** Passive drag surface: never grabs focus or blocks the native drag loop. */
export function FavoriteDropMenu(props: {snapshot: FavoriteDropMenuSnapshot; controller: FavoriteDropMenuController}) {
  let menuElement: HTMLDivElement | undefined;
  const menuOpen = createMemo(() => props.snapshot.open);
  const [bounds, setBounds] = createSignal(clampFavoriteDropMenu({left: 0, right: 0, top: 0, bottom: 0}, {width: window.innerWidth, height: window.innerHeight}));
  const updateBounds = () => {
    const trigger = document.querySelector('[data-favorite-drop="control"]')?.getBoundingClientRect();
    setBounds(clampFavoriteDropMenu(trigger ?? {left: 0, right: 0, top: 0, bottom: 0}, {width: window.innerWidth, height: window.innerHeight}));
  };
  createEffect(on(menuOpen, open => {
    if (!open) return;
    updateBounds(); window.addEventListener("resize", updateBounds);
    queueMicrotask(() => {
      if (props.snapshot.open && menuElement?.isConnected) props.controller.attach(menuElement, menuElement.querySelector<HTMLElement>(".favorite-drop-menu__entries"));
    });
    onCleanup(() => { window.removeEventListener("resize", updateBounds); props.controller.attach(null); });
  }));
  return <Show when={props.snapshot.open}>
    <div class="toolbar-popover favorite-drop-menu" data-favorite-drop="menu" role="region" aria-label="Favorites drop destinations"
      ref={menuElement}
      style={{left: `${bounds().left}px`, top: `${bounds().top}px`, width: `${bounds().width}px`, "max-height": `${bounds().maxHeight}px`}}>
      <h2 class="toolbar-popover__title">Drop on a favorite</h2>
      <div class="favorite-drop-menu__entries">
        <Show when={props.snapshot.loading}><p class="favorite-drop-menu__hint" role="status">Checking favorites…</p></Show>
        <Show when={!props.snapshot.loading && props.snapshot.total === 0}>
          <p class="favorite-drop-menu__hint">No favorites yet. Drop one folder on Favorites to save it.</p>
        </Show>
        <For each={props.snapshot.rows}>{(row, index) => <>
            <Show when={row.entry.group_id && (index() === 0 || props.snapshot.rows[index() - 1]?.entry.group_id !== row.entry.group_id)}>
            <h3 class="toolbar-popover__heading">{props.snapshot.groups.find(group => group.id === row.entry.group_id)?.name ?? "Favorites"}</h3>
          </Show>
          <div class="favorite-drop-menu__entry" classList={{"favorite-drop-menu__entry--hover": props.snapshot.hoveredId === row.entry.id}}
            data-favorite-entry={row.entry.id} aria-disabled={row.reason != null || props.snapshot.loading ? "true" : "false"}>
            <span class="favorite-drop-menu__label">{row.entry.name}</span>
            <span class="favorite-drop-menu__path" title={displayPath(row.entry.path)}>{displayPath(row.entry.path)}</span>
            <Show when={row.reason}><span class="favorite-drop-menu__reason">{row.reason}</span></Show>
          </div>
        </>}</For>
      </div>
      <Show when={props.snapshot.total > 0}><p class="favorite-drop-menu__hint">{props.snapshot.offset + 1}–{props.snapshot.offset + props.snapshot.rows.length} of {props.snapshot.total} · Hold at an edge to scroll</p></Show>
    </div>
  </Show>;
}
