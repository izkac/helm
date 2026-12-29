import { createSignal, Show } from "solid-js";
import type { CoreError } from "../coreError";
import type { FolderOpenResult, HotlistGoArgs } from "../generated/api";
import type { NetworkLocationDraft } from "./addNetworkLocation";
import { AddNetworkLocationOverlay } from "./AddNetworkLocationOverlay";
import { FavoritesManagerOverlay } from "./FavoritesManagerOverlay";
import { loadFolderConnectionOptions } from "./folderConnectionOptions";

export interface FavoriteChordFailure { error: CoreError; args: HotlistGoArgs }
export interface FavoriteChordProgress { result: FolderOpenResult; args: HotlistGoArgs }
export function FavoriteChordFeedback(props: {
  failure?: FavoriteChordFailure; progress?: FavoriteChordProgress;
  onRegistryChange: () => void; onRepaired: (id: string) => void;
}) {
  const [repair, setRepair] = createSignal<HotlistGoArgs>();
  const [connection, setConnection] = createSignal<{ draft: NetworkLocationDraft; attempt: number }>();
  const [error, setError] = createSignal<string>();
  const repairable = () => {
    const failure = props.failure, kind = failure?.error.api.kind;
    return failure?.args.id && typeof kind === "object" && "FavoriteValidation" in kind
      && kind.FavoriteValidation.field === "target";
  };
  async function connectionOptions() {
    const attempt = props.progress?.result.connection_attempt;
    if (attempt == null) return;
    try { setConnection(await loadFolderConnectionOptions(attempt)); }
    catch (failure) { setError(String(failure)); }
  }
  return <>
    <Show when={props.progress}><span role="status">Opening favorite…</span>
      <Show when={props.progress?.result.connection_attempt != null}><button type="button" class="favorites-picker__link"
        onClick={() => void connectionOptions()}>Connection options…</button></Show>
    </Show>
    <Show when={repairable()}><button type="button" class="favorites-picker__link" data-testid="favorite-chord-repair"
      onClick={() => setRepair(props.failure!.args)}>Repair favorite…</button></Show>
    <Show when={error()}><span class="statusbar__error">{error()}</span></Show>
    <Show when={repair()}>{args => <FavoritesManagerOverlay initialId={args().id!} context={args().context ?? undefined}
      onRegistryChange={props.onRegistryChange} onSaved={result => { if (result.record_id) props.onRepaired(result.record_id); }}
      onClose={() => setRepair(undefined)} />}</Show>
    <Show when={connection()}>{options => <AddNetworkLocationOverlay initialDraft={options().draft} initialAttempt={options().attempt}
      deferOpen onOpened={() => setConnection(undefined)} onClose={() => setConnection(undefined)} />}</Show>
  </>;
}
