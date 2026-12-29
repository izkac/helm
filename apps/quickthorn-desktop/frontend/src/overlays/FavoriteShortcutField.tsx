import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import { FavoriteShortcutController } from "./favoriteShortcut";
import { bindingPreviewWarnings } from "./favoriteBindings";
import type { KeymapListCallbacks } from "./keymap";
const EMPTY: readonly string[] = [];
export interface FavoriteShortcutFieldProps {
  favoriteId: string | null; name: string; bindings?: readonly string[]; disabled?: boolean; allowAdd?: boolean;
  onWritten: () => void | Promise<void>; onBusyChange?: (busy: boolean) => void;
  trackWrite?: KeymapListCallbacks["trackWrite"];
}
export function FavoriteShortcutField(props: FavoriteShortcutFieldProps) {
  const controller = new FavoriteShortcutController(() => setTick(value => value + 1), props.onWritten, undefined, props.trackWrite);
  const [tick, setTick] = createSignal(0);
  const state = () => { tick(); return controller.snapshot(); };
  let field: HTMLFieldSetElement | undefined, capture: HTMLButtonElement | undefined, confirm: HTMLButtonElement | undefined;
  let origin: HTMLButtonElement | undefined, interaction = false, alive = true;
  let targetId: string | null = null, focusedPreview: unknown = null;
  const ownsFocus = () => document.activeElement === document.body || field?.contains(document.activeElement) === true;
  createEffect(() => {
    if (props.favoriteId !== targetId) { interaction = false; targetId = props.favoriteId; }
    controller.setTarget(props.favoriteId, props.name, props.bindings ?? EMPTY);
  });
  createEffect(() => {
    const current = state();
    if (current.preview && current.preview !== focusedPreview && ownsFocus()) {
      queueMicrotask(() => { if (alive && ownsFocus()) confirm?.focus(); });
    }
    focusedPreview = current.preview;
    if (interaction && !current.armed && !current.preview && !current.busy) {
      interaction = false;
      queueMicrotask(() => { if (alive && ownsFocus() && origin?.isConnected) origin.focus(); });
    }
  });
  createEffect(() => props.onBusyChange?.(state().busy));
  onCleanup(() => { alive = false; controller.dispose(); props.onBusyChange?.(false); });
  function arm(invoker: HTMLButtonElement, chord?: string) { origin = invoker; interaction = true; controller.arm(chord); queueMicrotask(() => { if (alive) capture?.focus(); }); }
  return <fieldset ref={field} class="favorite-shortcut" data-testid="favorite-shortcut-field" disabled={props.disabled || state().busy || (!props.favoriteId && !state().bindings.length)}>
    <legend>Keyboard shortcut</legend>
    <Show when={!props.favoriteId && !state().bindings.length}><p class="favorites-manager__help">Save this favorite before assigning a workspace shortcut.</p></Show>
    <For each={state().bindings}>{chord => <div class="favorite-shortcut__binding">
      <kbd>{chord}</kbd>
      <button type="button" class="favorites-picker__link" onClick={() => void controller.remove(chord)}>Remove shortcut</button>
      <button type="button" class="favorites-picker__link" disabled={!props.favoriteId} onClick={event => arm(event.currentTarget, chord)}>Change</button>
    </div>}</For>
    <Show when={props.allowAdd !== false}><button type="button" class="shell-overlay__btn" disabled={!props.favoriteId} onClick={event => arm(event.currentTarget)}>Add shortcut</button></Show>
    <Show when={state().armed}><button ref={capture} type="button" class="keymap-capture" data-testid="favorite-shortcut-capture"
      onKeyDown={event => { event.preventDefault(); event.stopPropagation(); if (!event.isComposing && event.keyCode !== 229) void controller.capture(event); }}>
      Press one shortcut for {state().name}. Escape cancels; multi-key sequences are not recorded.
    </button></Show>
    <Show when={state().preview}>{preview => <div class="favorite-shortcut__preview" data-testid="favorite-shortcut-preview">
      <p>Assign <kbd>{preview().chord}</kbd> to {state().name}?</p>
      <ul><For each={bindingPreviewWarnings(preview())}>{warning => <li>{warning}</li>}</For></ul>
      <button ref={confirm} type="button" class="shell-overlay__btn shell-overlay__btn--primary" onClick={() => void controller.confirm()}>Confirm shortcut</button>
      <button type="button" class="shell-overlay__btn" onClick={() => controller.cancel()}>Cancel shortcut</button>
    </div>}</Show>
    <Show when={state().notice}><p class="favorites-manager__help" role="status">{state().notice}</p></Show>
    <Show when={state().error}><p class="shell-overlay__error" data-testid="favorite-shortcut-error" role="alert">{state().error}</p></Show>
  </fieldset>;
}
