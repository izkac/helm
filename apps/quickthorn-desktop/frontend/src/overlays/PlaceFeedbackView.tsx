import { createSignal, For, Show } from "solid-js";
import { unavailableReason } from "./places";
import type { NetworkLocationDraft } from "./addNetworkLocation";
import { AddNetworkLocationOverlay } from "./AddNetworkLocationOverlay";
import { loadFolderConnectionOptions } from "./folderConnectionOptions";
import { placeFeedback, type PlaceFeedbackModel, type PlaceFeedbackStore } from "./placeFeedback";

/** Title and one line per side or entry; a pending line offers the shared connection options. */
export function PlaceOutcome(props: { model: PlaceFeedbackModel; onConnection: (attempt: number) => void }) {
  return <div class="place-outcome">
    <p class="place-outcome__title">{props.model.title}</p>
    <ul class="place-outcome__lines"><For each={props.model.lines}>{line =>
      <li data-tone={line.tone}>{line.text}
        <Show when={line.connectionAttempt != null}>
          {" "}<button type="button" class="favorites-picker__link" onClick={() => props.onConnection(line.connectionAttempt as number)}>Connection options…</button></Show>
      </li>}</For></ul>
  </div>;
}

/** Status-bar result of the last pair or group activation, with Undo open while a receipt exists. */
export function PlaceFeedback(props: { store?: PlaceFeedbackStore; onUndone?: () => void }) {
  const store = () => props.store ?? placeFeedback;
  const [connection, setConnection] = createSignal<{ draft: NetworkLocationDraft; attempt: number }>();
  const [error, setError] = createSignal<string>();
  const undoReason = () => unavailableReason(store().undoState());
  async function connectionOptions(attempt: number) {
    try { setError(undefined); setConnection(await loadFolderConnectionOptions(attempt)); }
    catch (failure) { setError(String(failure)); }
  }
  async function undo() {
    if (await store().undo()) props.onUndone?.();
  }
  return <>
    <Show when={store().model()}>{model => <div class="statusbar__place" role="status" data-testid="place-feedback">
      <PlaceOutcome model={model()} onConnection={attempt => void connectionOptions(attempt)} />
      <span class="statusbar__place-actions">
        <Show when={model().undoAvailable}><button type="button" disabled={undoReason() !== null} title={undoReason() ?? undefined} onClick={() => void undo()}>Undo open</button></Show>
        <button type="button" aria-label="Dismiss place feedback" onClick={() => store().dismiss()}>Dismiss</button>
      </span>
      <Show when={error()}><span class="statusbar__error">{error()}</span></Show>
    </div>}</Show>
    <Show when={connection()}>{options => <AddNetworkLocationOverlay initialDraft={options().draft} initialAttempt={options().attempt}
      deferOpen onOpened={() => setConnection(undefined)} onClose={() => setConnection(undefined)} />}</Show>
  </>;
}
