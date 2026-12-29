/**
 * Split File dialog (`file.split`): source summary, destination directory,
 * part size preset or custom size (>= 64 KiB), and companion manifest format.
 *
 * Pure UI component: never imports `invoke` or `coreCommandGateway`.
 */
import { OperationHeader, useOperationDialog } from "./OperationDialog";
import { createSignal, For, onMount, Show } from "solid-js";
import type { SplitFileArgs, SplitManifestKind } from "../generated/api";
import { handleArgumentPromptKey } from "./argumentPromptKeys";
import {
  buildSplitFileArgs,
  DEFAULT_SPLIT_PRESET_ID,
  SPLIT_MANIFEST_OPTIONS,
  SPLIT_SIZE_PRESETS,
} from "./attributesSplitDialogs";

export interface SplitFileDialogProps {
  sourceName: string;
  initialDestinationDir: string | null;
  onConfirm: (args: SplitFileArgs) => void;
  onCancel: () => void;
}

export function SplitFileDialog(props: SplitFileDialogProps) {
  const [destinationDir, setDestinationDir] = createSignal(props.initialDestinationDir ?? "");
  const [presetId, setPresetId] = createSignal(DEFAULT_SPLIT_PRESET_ID);
  const [customSize, setCustomSize] = createSignal("10M");
  const [manifest, setManifest] = createSignal<SplitManifestKind>("none");
  const [error, setError] = createSignal<string | null>(null);

  let container!: HTMLDialogElement;
  useOperationDialog(() => container, () => props.onCancel());
  let presetRef: HTMLSelectElement | undefined;

  onMount(() => {
    presetRef?.focus();
  });

  function currentPartSizeInput(): string {
    const preset = SPLIT_SIZE_PRESETS.find((candidate) => candidate.id === presetId());
    if (preset?.bytes != null) return String(preset.bytes);
    return customSize();
  }

  function submit() {
    const result = buildSplitFileArgs({
      partSizeInput: currentPartSizeInput(),
      manifest: manifest(),
      destinationDir: destinationDir(),
    });
    if (!result.ok) {
      setError(result.error);
      return;
    }
    setError(null);
    props.onConfirm(result.args);
  }

  return (
    <dialog
      ref={container}
      class="name-prompt"
      role="dialog"
      aria-modal="true"
      aria-label="Split file"
      data-testid="split-file-dialog"
      onKeyDown={event => handleArgumentPromptKey(event, container, props.onCancel, submit)}
    >
      <OperationHeader icon="columns" title="Split file">
        <span class="name-prompt__label" data-testid="split-source-summary">
          {props.sourceName}
        </span>
      </OperationHeader>

      <label class="name-prompt__field">
        <span class="name-prompt__label">Destination folder (blank = other pane)</span>
        <input
          class="name-prompt__input"
          type="text"
          data-testid="split-destination-dir"
          value={destinationDir()}
          onInput={(e) => {
            setDestinationDir(e.currentTarget.value);
            setError(null);
          }}
          autocomplete="off"
          spellcheck={false}
        />
      </label>

      <label class="name-prompt__field">
        <span class="name-prompt__label">Part size</span>
        <select
          ref={presetRef}
          class="name-prompt__input"
          data-testid="split-size-preset"
          value={presetId()}
          onChange={(e) => {
            setPresetId(e.currentTarget.value);
            setError(null);
          }}
        >
          <For each={SPLIT_SIZE_PRESETS}>{(preset) => <option value={preset.id}>{preset.label}</option>}</For>
        </select>
      </label>

      <Show when={presetId() === "custom"}>
        <label class="name-prompt__field">
          <span class="name-prompt__label">Custom size (min 64 KB, e.g. 500K, 25M, 1G)</span>
          <input
            class="name-prompt__input"
            type="text"
            data-testid="split-size-custom"
            value={customSize()}
            onInput={(e) => {
              setCustomSize(e.currentTarget.value);
              setError(null);
            }}
            autocomplete="off"
            spellcheck={false}
          />
        </label>
      </Show>

      <label class="name-prompt__field">
        <span class="name-prompt__label">Integrity manifest</span>
        <select
          class="name-prompt__input"
          data-testid="split-manifest"
          value={manifest()}
          onChange={(e) => {
            setManifest(e.currentTarget.value as SplitManifestKind);
            setError(null);
          }}
        >
          <For each={SPLIT_MANIFEST_OPTIONS}>
            {(option) => <option value={option.id}>{option.label}</option>}
          </For>
        </select>
      </label>

      <Show when={error()}>
        {(text) => (
          <span class="name-prompt__error" role="alert" data-testid="split-error">
            {text()}
          </span>
        )}
      </Show>

      <div class="name-prompt__actions">
        <button type="button" class="name-prompt__btn" onClick={() => props.onCancel()}>
          Cancel
        </button>
        <button
          type="button"
          class="name-prompt__btn name-prompt__btn--primary"
          data-testid="split-submit"
          onClick={() => submit()}
        >
          Split
        </button>
      </div>
    </dialog>
  );
}
