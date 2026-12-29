import { createMemo, createSignal, For, Show } from "solid-js";
import { DEFAULT_REMOTE_EDIT_MAX_BYTES, formatMaxBytesMiB, parseMaxBytesInput } from "../edit-sessions/editSize";
import type { RemoteEditSyncMode } from "../generated/api";
import { segmentedKeyDownFor } from "./setting-controls";
import {
  REMOTE_EDIT_LIMIT_HELP, REMOTE_EDIT_LIMIT_LABEL, REMOTE_EDIT_MODE_HELP, REMOTE_EDIT_MODE_LABEL,
} from "./settingsSearch";
import { createRemoteEditMaxBytesController, createRemoteEditSyncModeController, REMOTE_EDIT_SYNC_MODE_OPTIONS } from "./tools";

type OnError = (reason: string | null) => void;

function SaveBackMode(props: { initial: RemoteEditSyncMode; onError: OnError }) {
  const [highlight, setHighlight] = createSignal(0);
  const [saved, setSaved] = createSignal(props.initial);
  const options = REMOTE_EDIT_SYNC_MODE_OPTIONS;
  const controller = createRemoteEditSyncModeController({
    onHighlightChange: setHighlight, onApplied: setSaved, onError: props.onError,
  });
  controller.initialize(props.initial);

  return (
    <div class="remote-edit-setting">
      <p class="appearance-choice__label" id="tools-remote-edit-mode-label">{REMOTE_EDIT_MODE_LABEL}</p>
      <p class="appearance-choice__help" id="tools-remote-edit-mode-help">{REMOTE_EDIT_MODE_HELP}</p>
      <div class="edit-session-actions">
        <div
          class="appearance-segmented remote-edit-segmented"
          role="radiogroup"
          aria-labelledby="tools-remote-edit-mode-label"
          aria-describedby="tools-remote-edit-mode-help"
          data-setting-id="tools.remote_edit_sync_mode"
          tabIndex={0}
          aria-activedescendant={`tools-remote-edit-mode-${options[highlight()]?.id}`}
          onKeyDown={segmentedKeyDownFor(controller, options.length)}
        >
          <For each={options}>
            {(option, index) => (
              <div id={`tools-remote-edit-mode-${option.id}`} role="radio" aria-checked={highlight() === index()}
                class="appearance-segment" classList={{ "appearance-segment--selected": highlight() === index() }}
                data-testid={`tools-remote-edit-sync-${option.id}`} onClick={() => void controller.select(index())}>
                <span class="appearance-segment__label">{option.label}</span>
              </div>
            )}
          </For>
        </div>
        <button type="button" class="shell-overlay__btn settings-reset-btn" disabled={saved() === "prompt" && highlight() === 0}
          aria-label="Reset remote edit save mode to default" onClick={() => void controller.select(0)}>
          Reset to default
        </button>
      </div>
    </div>
  );
}

function sizeInputError(input: string): string | undefined {
  try {
    parseMaxBytesInput(input);
  } catch (reason) {
    return reason instanceof Error ? reason.message : String(reason);
  }
}

function EditSizeLimit(props: { initial: number; onError: OnError }) {
  const [draft, setDraft] = createSignal("");
  const [saved, setSaved] = createSignal("");
  const controller = createRemoteEditMaxBytesController({
    onDraftChange: setDraft, onStoredChange: setSaved, onError: props.onError,
  });
  const defaultValue = formatMaxBytesMiB(DEFAULT_REMOTE_EDIT_MAX_BYTES);
  controller.initialize(formatMaxBytesMiB(props.initial));
  const invalid = createMemo(() => sizeInputError(draft()));
  const canSave = () => !invalid() && draft() !== saved();

  return (
    <form class="remote-edit-setting" onSubmit={(event) => {
      event.preventDefault();
      if (canSave()) void controller.submit();
    }}>
      <label class="appearance-choice__label" for="tools-remote-edit-max-bytes">{REMOTE_EDIT_LIMIT_LABEL}</label>
      <p class="appearance-choice__help" id="tools-remote-edit-limit-help">{REMOTE_EDIT_LIMIT_HELP}</p>
      <div class="edit-session-actions">
        <input id="tools-remote-edit-max-bytes" class="shell-overlay__filter remote-edit-limit"
          type="text" inputMode="decimal" autocomplete="off" spellcheck={false}
          data-setting-id="tools.remote_edit_max_bytes"
          aria-describedby="tools-remote-edit-limit-help tools-remote-edit-limit-feedback"
          aria-invalid={Boolean(invalid())} value={draft()}
          onInput={(event) => { props.onError(null); controller.setDraft(event.currentTarget.value); }} />
        <button type="submit" class="shell-overlay__btn shell-overlay__btn--primary"
          data-testid="tools-remote-edit-max-bytes-save" disabled={!canSave()}>Save size limit</button>
        <button type="button" class="shell-overlay__btn settings-reset-btn"
          aria-label="Reset external edit size limit to default" disabled={saved() === defaultValue && draft() === saved()}
          onClick={() => { controller.setDraft(defaultValue); void controller.submit(); }}>Reset to default</button>
      </div>
      <p class="appearance-choice__help" id="tools-remote-edit-limit-feedback" role="status">
        <span data-testid="tools-remote-edit-max-bytes-stored">Saved: {saved()} MB</span>
        <Show when={invalid()}>{text => <span class="edit-session-row__error"> — {text()}</span>}</Show>
      </p>
    </form>
  );
}

export function RemoteEditSettings(props: { mode: RemoteEditSyncMode; maxBytes: number }) {
  const [error, setError] = createSignal<string | null>(null);
  return (
    <>
      <hr class="settings-overlay__divider" />
      <div class="appearance-group__head"><p class="appearance-group__label">Remote and archive editing (F4)</p></div>
      <SaveBackMode initial={props.mode} onError={setError} />
      <EditSizeLimit initial={props.maxBytes} onError={setError} />
      <Show when={error()}>{text => <p class="shell-overlay__error" role="alert">{text()}</p>}</Show>
    </>
  );
}
