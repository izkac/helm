import { createEffect, createSignal, onCleanup, onMount, Show } from "solid-js";
import { type DroppedFavoriteOffer, type DroppedFavoriteState, droppedConnectionDraft } from "./droppedFavorite";
import { AddNetworkLocationOverlay } from "./AddNetworkLocationOverlay";
import { FavoritesManagerOverlay } from "./FavoritesManagerOverlay";
import type { FavoriteDraft } from "./favoritesManager";
import { closeShellDialog } from "./dialog";
import { trapTabFocus } from "./focusTrap";

interface Props { controller: DroppedFavoriteOffer; state: DroppedFavoriteState | null; onRegistryChange?: () => void }

/** The pending observation is separate from the folder-only Save offer. */
export function DroppedFavoriteOverlay(props: Props) {
  const escapePending = (event: KeyboardEvent) => {
    if (event.key !== "Escape" || props.state?.phase !== "inspecting") return;
    event.preventDefault(); event.stopImmediatePropagation(); props.controller.dismiss();
  };
  onMount(() => window.addEventListener("keydown", escapePending, true));
  onCleanup(() => { window.removeEventListener("keydown", escapePending, true); props.controller.dismiss(); });
  const position = () => {
    const rect = document.querySelector('[data-favorite-drop="control"]')?.getBoundingClientRect();
    return {position: "fixed" as const, left: Math.max(8, Math.min(rect?.left ?? 8, window.innerWidth - 288)) + "px",
      top: Math.max(8, Math.min(rect?.bottom ?? 48, window.innerHeight - 100)) + "px", width: "min(17rem, calc(100vw - 16px))"};
  };
  return <>
    <Show when={props.state?.phase === "inspecting" && props.state.pending}>
      <aside class="toolbar-popover" style={position()} aria-label="Checking dropped folder">
        <p class="toolbar-popover__title" role="status">Checking folder…</p>
        <button type="button" class="toolbar-popover__action" onClick={() => props.controller.dismiss()}>Cancel</button>
      </aside>
    </Show>
    <Show when={props.state && props.state.phase !== "inspecting"}>
      <FolderOfferDialog controller={props.controller} state={props.state} onRegistryChange={props.onRegistryChange} />
    </Show>
  </>;
}

function FolderOfferDialog(props: Props) {
  const intent = props.state!.intent;
  const [manager, setManager] = createSignal<{id?: string; draft?: Partial<FavoriteDraft>} | null>(null);
  let dialog: HTMLDialogElement | undefined, save: HTMLButtonElement | undefined, close: HTMLButtonElement | undefined;
  const focusPrimary = () => queueMicrotask(() => {
    if (dialog?.open && !props.state?.connectionOpen && !manager()) (props.state?.phase === "ready" ? save : close)?.focus();
  });
  createEffect(() => {
    const state = props.state;
    if (state?.existingId) setManager({id: state.existingId});
    state?.phase; state?.saving; state?.connectionOpen;
    focusPrimary();
  });
  onMount(() => { if (props.state?.phase !== "existing") dialog?.showModal(); focusPrimary(); });
  onCleanup(() => closeShellDialog(dialog));
  const dismiss = () => { if (!props.state?.saving) { closeShellDialog(dialog); props.controller.dismiss(intent); } };
  return <>
    <Show when={props.state?.phase !== "existing"}>
      <dialog ref={dialog} class="shell-overlay" aria-labelledby="dropped-favorite-title"
        data-testid={props.state?.phase === "guidance" ? "favorite-drop-guidance" : "dropped-favorite-offer"}
        onClose={() => props.controller.dismiss(intent)} onCancel={event => { event.preventDefault(); dismiss(); }}
        onKeyDown={event => {
          event.stopPropagation();
          if (trapTabFocus(dialog, event)) return;
          if (event.key === "Enter" && (event.target === save || event.target === dialog) && props.state?.phase === "ready") {
            event.preventDefault(); void props.controller.save();
          }
        }}>
        <header class="shell-overlay__header"><h2 id="dropped-favorite-title" class="shell-overlay__title">
          {props.state?.phase === "guidance" ? "Favorites" : props.state?.phase === "saved" ? "Saved to favorites" : "Save folder as favorite?"}
        </h2></header>
        <div class="shell-overlay__body">
          <Show when={props.state?.draft?.name}><p>{props.state?.draft?.name}</p></Show>
          <Show when={props.state?.error}><p class="shell-overlay__error" role="alert">{props.state?.error}</p></Show>
          <Show when={props.state?.saving}><p class="shell-overlay__hint" role="status">Saving…</p></Show>
          <Show when={props.state?.phase === "saved"}><p role="status">Saved</p></Show>
        </div>
        <footer class="shell-overlay__actions">
          <Show when={props.state?.phase === "ready"}>
            <button ref={save} type="button" class="shell-overlay__btn shell-overlay__btn--primary" disabled={props.state?.saving}
              onClick={() => void props.controller.save()}>Save</button>
          </Show>
          <Show when={props.state?.phase === "saved"}>
            <Show when={props.state?.feedback?.record_id}>{id => <button type="button" class="shell-overlay__btn" disabled={props.state?.saving}
              onClick={() => setManager({id: id()})}>Edit</button>}</Show>
            <Show when={props.state?.feedback?.undo_token}><button type="button" class="shell-overlay__btn" disabled={props.state?.saving}
              onClick={() => void props.controller.undo()}>Undo</button></Show>
          </Show>
          <Show when={props.state?.error && props.state.draft?.connection}>
            <button type="button" class="shell-overlay__btn" disabled={props.state?.saving} onClick={() => setManager({draft: {
              name: props.state!.draft!.name, targetKind: "saved_connection", relativePath: props.state!.draft!.connection!.relative_path,
            }})}>Manage favorites</button>
          </Show>
          <button ref={close} type="button" class="shell-overlay__btn" disabled={props.state?.saving} onClick={dismiss}>
            {props.state?.phase === "ready" ? "Cancel" : "Close"}
          </button>
        </footer>
      </dialog>
    </Show>
    <Show when={props.state?.connectionOpen && props.state.draft}>{draft => {
      const intent = props.state!.intent;
      return <AddNetworkLocationOverlay initialDraft={droppedConnectionDraft(draft())}
        onSaved={id => { void props.controller.connectionSaved(id, intent); }}
        onClose={() => { props.controller.cancelConnection(intent); focusPrimary(); }} />;
    }}</Show>
    <Show when={manager()}>{edit => <FavoritesManagerOverlay initialId={edit().id} initialDraft={edit().draft}
      onRegistryChange={props.onRegistryChange}
      onSaved={() => { if (edit().draft) props.controller.dismiss(intent); }}
      onClose={() => { setManager(null); if (props.state?.phase === "existing") props.controller.dismiss(intent); else focusPrimary(); }} />}</Show>
  </>;
}
