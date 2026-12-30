import { createEffect, createSignal, For, on, onMount, Show } from "solid-js";
import {
  clearConfirmation, clearedMessage, clearSuggestions, MAX_EXCLUSIONS, outcomeMessage, suggestionCount,
  writeSuggestionSettings, loadSuggestionSettings, latestOutcome, type SuggestionSettings,
} from "./suggestionSettings";
import type { SettingsPatch } from "./setting-controls";

/** Folder-suggestion controls, nested under "Keep recent folders" in General → Navigation. */
export function SuggestionSettingsGroup(props: { recentFolders: boolean }) {
  const [settings, setSettings] = createSignal<SuggestionSettings | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [status, setStatus] = createSignal<string | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const [draft, setDraft] = createSignal("");
  const [draftError, setDraftError] = createSignal<string | null>(null);
  const [confirming, setConfirming] = createSignal<number | null>(null);

  async function load() {
    try { setSettings(await loadSuggestionSettings()); }
    catch (err) { setError(err instanceof Error ? err.message : String(err)); }
  }
  onMount(() => void load());
  // The master switch lives in the parent; re-read what the store holds when it changes.
  createEffect(on(() => props.recentFolders, () => void load(), { defer: true }));
  // Any settings write that changed suggestion state (this group's controls or the
  // master switch) reports core's typed outcome here.
  createEffect(on(latestOutcome, latest => { if (latest) setStatus(outcomeMessage(latest.outcome)); }, { defer: true }));

  const stored = () => settings();
  const master = () => props.recentFolders;
  const on_ = () => master() && !!stored()?.enabled;
  const nestedDisabled = () => busy() || !stored() || !on_();

  async function write(patch: SettingsPatch): Promise<boolean> {
    setBusy(true); setError(null); setStatus(null);
    try {
      const result = await writeSuggestionSettings(patch);
      setSettings(result.settings);
      setStatus(outcomeMessage(result.outcome));
      return true;
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      await load();
      return false;
    } finally { setBusy(false); }
  }
  async function addPattern(event?: Event) {
    event?.preventDefault();
    const pattern = draft().trim(), current = stored();
    if (!pattern || !current || busy()) return;
    setDraftError(null);
    setBusy(true); setError(null); setStatus(null);
    try {
      const result = await writeSuggestionSettings({ suggestion_exclusions: [...current.exclusions, pattern] });
      setSettings(result.settings); setStatus(outcomeMessage(result.outcome)); setDraft("");
    } catch (err) {
      // The draft stays in the field with core's typed reason; the stored list is unchanged.
      setDraftError(err instanceof Error ? err.message : String(err));
      await load();
    } finally { setBusy(false); }
  }
  async function askClear() {
    if (busy()) return;
    setBusy(true); setError(null); setStatus(null);
    try { setConfirming(await suggestionCount()); }
    catch (err) { setError(err instanceof Error ? err.message : String(err)); }
    finally { setBusy(false); }
  }
  async function confirmClear() {
    setBusy(true); setError(null);
    try { setStatus(clearedMessage(await clearSuggestions())); setConfirming(null); }
    catch (err) { setError(err instanceof Error ? err.message : String(err)); }
    finally { setBusy(false); }
  }

  return <div class="suggestion-settings" data-testid="suggestion-settings">
    <div class="appearance-choice settings-row settings-row--nested">
      <div class="appearance-choice__copy">
        <label class="appearance-choice__label" for="general-folder-suggestions">Suggest frequently used folders</label>
        <p class="appearance-choice__help" id="general-folder-suggestions-help">
          Learns the local folders you visit, on this device only, and lists them under Suggested in the Favorites picker. Turning this off deletes what was learned.
          <Show when={!master()}> Off while recent folders are not kept.</Show></p>
      </div>
      <input id="general-folder-suggestions" class="settings-switch" type="checkbox" data-testid="general-folder-suggestions"
        data-setting-id="general.folder-suggestions" aria-describedby="general-folder-suggestions-help"
        checked={on_()} disabled={busy() || !stored() || !master()}
        onChange={event => void write({ folder_suggestions: event.currentTarget.checked })} />
    </div>
    <div class="appearance-choice settings-row settings-row--nested settings-row--nested-2">
      <div class="appearance-choice__copy">
        <label class="appearance-choice__label" for="general-suggest-network">Include network folders</label>
        <p class="appearance-choice__help" id="general-suggest-network-help">Mapped drives and network shares are skipped unless this is on.</p>
      </div>
      <input id="general-suggest-network" class="settings-switch" type="checkbox" data-testid="general-suggest-network"
        data-setting-id="general.suggest-network-folders" aria-describedby="general-suggest-network-help"
        checked={on_() && !!stored()?.network} disabled={nestedDisabled()}
        onChange={event => void write({ suggest_network_folders: event.currentTarget.checked })} />
    </div>
    <div class="appearance-choice settings-row settings-row--nested settings-row--nested-2">
      <div class="appearance-choice__copy">
        <label class="appearance-choice__label" for="general-suggest-removable">Include removable drives</label>
        <p class="appearance-choice__help" id="general-suggest-removable-help">USB sticks, SD cards and other removable media are skipped unless this is on.</p>
      </div>
      <input id="general-suggest-removable" class="settings-switch" type="checkbox" data-testid="general-suggest-removable"
        data-setting-id="general.suggest-removable-folders" aria-describedby="general-suggest-removable-help"
        checked={on_() && !!stored()?.removable} disabled={nestedDisabled()}
        onChange={event => void write({ suggest_removable_folders: event.currentTarget.checked })} />
    </div>
    <div class="settings-row settings-row--nested settings-row--nested-2 suggestion-exclusions" data-setting-id="general.suggestion-exclusions">
      <div class="appearance-choice__copy">
        <p class="appearance-choice__label" id="general-suggestion-exclusions-label">Excluded folders</p>
        <p class="appearance-choice__help" id="general-suggestion-exclusions-help">
          Folders matching these patterns are never suggested, for example <code>~/private/**</code> or <code>**/node_modules</code>.
          <span data-testid="suggestion-exclusion-count"> {stored()?.exclusions.length ?? 0} of {MAX_EXCLUSIONS}</span></p>
      </div>
      <ul class="suggestion-exclusions__list" aria-labelledby="general-suggestion-exclusions-label">
        <For each={stored()?.exclusions ?? []}>{pattern => <li class="suggestion-exclusions__item">
          <code>{pattern}</code>
          <button type="button" class="shell-overlay__btn" disabled={nestedDisabled()} aria-label={"Remove exclusion " + pattern}
            onClick={() => void write({ suggestion_exclusions: (stored()?.exclusions ?? []).filter(item => item !== pattern) })}>Remove</button>
        </li>}</For>
      </ul>
      <form class="suggestion-exclusions__add" onSubmit={event => void addPattern(event)}>
        <input type="text" class="shell-overlay__filter" data-testid="suggestion-exclusion-input" aria-label="New excluded folder pattern"
          aria-describedby="general-suggestion-exclusions-help" aria-invalid={draftError() ? "true" : undefined}
          value={draft()} disabled={nestedDisabled() || (stored()?.exclusions.length ?? 0) >= MAX_EXCLUSIONS}
          onInput={event => { setDraft(event.currentTarget.value); setDraftError(null); }} placeholder="~/private/**" />
        <button type="submit" class="shell-overlay__btn" data-testid="suggestion-exclusion-add"
          disabled={nestedDisabled() || !draft().trim() || (stored()?.exclusions.length ?? 0) >= MAX_EXCLUSIONS}>Add</button>
      </form>
      <Show when={draftError()}><p class="shell-overlay__error" role="alert" data-testid="suggestion-exclusion-error">{draftError()}</p></Show>
    </div>
    <div class="appearance-choice settings-row settings-row--nested">
      <div class="appearance-choice__copy">
        <p class="appearance-choice__label">Clear suggestions</p>
        <p class="appearance-choice__help">Removes every learned folder. Favorites and session recents stay.</p>
      </div>
      <button type="button" class="shell-overlay__btn" data-testid="clear-suggestions" data-setting-id="general.clear-suggestions"
        disabled={busy() || !on_()} onClick={() => void askClear()}>Clear suggestions…</button>
    </div>
    <Show when={confirming() !== null}><div class="suggestion-settings__confirm" role="alertdialog" aria-modal="false" aria-label="Clear suggestions" data-testid="clear-confirm">
      <p>{clearConfirmation(confirming()!)}</p>
      <button type="button" class="shell-overlay__btn shell-overlay__btn--primary" disabled={busy()} data-testid="clear-confirm-yes"
        ref={element => queueMicrotask(() => element.focus())} onClick={() => void confirmClear()}>Clear</button>
      <button type="button" class="shell-overlay__btn" data-testid="clear-confirm-cancel" onClick={() => setConfirming(null)}>Cancel</button>
    </div></Show>
    <Show when={status()}><p class="appearance-choice__help" role="status" data-testid="suggestion-settings-status">{status()}</p></Show>
    <Show when={error()}><p class="shell-overlay__error" role="alert" data-testid="suggestion-settings-error">{error()}</p></Show>
  </div>;
}
