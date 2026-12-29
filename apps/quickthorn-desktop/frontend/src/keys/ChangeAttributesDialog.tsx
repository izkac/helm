/**
 * Change Attributes dialog (`file.change_attributes`): capability-aware
 * timestamps, Windows attribute flags (tri-state), POSIX octal mode, and
 * recursive traversal toggle.
 *
 * Pure UI component: never imports `invoke` or `coreCommandGateway`.
 */
import { OperationHeader, useOperationDialog } from "./OperationDialog";
import { createSignal, onMount, Show } from "solid-js";
import type { ChangeAttributesArgs, LocationCapabilities } from "../generated/api";
import { handleArgumentPromptKey } from "./argumentPromptKeys";
import {
  buildChangeAttributesArgs,
  hasAnyAttributeCapability,
  type TimestampMode,
  type TriState,
} from "./attributesSplitDialogs";

export interface ChangeAttributesDialogProps {
  targetSummary: string;
  capabilities: LocationCapabilities;
  onConfirm: (args: ChangeAttributesArgs) => void;
  onCancel: () => void;
}

export function ChangeAttributesDialog(props: ChangeAttributesDialogProps) {
  const [timestampMode, setTimestampMode] = createSignal<TimestampMode>("unchanged");
  const [mtimeInput, setMtimeInput] = createSignal("");
  const [atimeInput, setAtimeInput] = createSignal("");
  const [referencePath, setReferencePath] = createSignal("");
  const [readOnly, setReadOnly] = createSignal<TriState>("unchanged");
  const [hidden, setHidden] = createSignal<TriState>("unchanged");
  const [archive, setArchive] = createSignal<TriState>("unchanged");
  const [posixModeInput, setPosixModeInput] = createSignal("");
  const [recursive, setRecursive] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  let container!: HTMLDialogElement;
  useOperationDialog(() => container, () => props.onCancel());
  let firstControl: HTMLSelectElement | HTMLInputElement | HTMLButtonElement | undefined;
  let cancelRef: HTMLButtonElement | undefined;

  const anySupported = () => hasAnyAttributeCapability(props.capabilities);

  onMount(() => {
    if (anySupported() && firstControl && !firstControl.disabled) {
      firstControl.focus();
    } else {
      cancelRef?.focus();
    }
  });

  function submit() {
    const result = buildChangeAttributesArgs(
      {
        timestampMode: timestampMode(),
        mtimeInput: mtimeInput(),
        atimeInput: atimeInput(),
        referencePath: referencePath(),
        readOnly: readOnly(),
        hidden: hidden(),
        archive: archive(),
        posixModeInput: posixModeInput(),
        recursive: recursive(),
      },
      props.capabilities,
    );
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
      aria-label="Change attributes"
      data-testid="change-attributes-dialog"
      onKeyDown={event => handleArgumentPromptKey(event, container, props.onCancel, () => { if (anySupported()) submit(); })}
    >
      <OperationHeader icon="wrench" title="Change attributes">
        <span class="name-prompt__label" data-testid="attrs-target-summary">
          {props.targetSummary}
        </span>
      </OperationHeader>

      <Show when={!anySupported()}>
        <p class="name-prompt__error" role="status" data-testid="attrs-unsupported-banner">
          Attribute changes are not supported at this location (for example, inside a read-only archive).
        </p>
      </Show>

      <label class="name-prompt__field">
        <span class="name-prompt__label">
          Modification time
          <Show when={!props.capabilities.set_mtime}>{" — unsupported on this location"}</Show>
        </span>
        <select
          ref={(el) => {
            if (!firstControl && props.capabilities.set_mtime) firstControl = el;
          }}
          class="name-prompt__input"
          data-testid="attrs-timestamp-mode"
          disabled={!props.capabilities.set_mtime}
          value={timestampMode()}
          onChange={(e) => {
            setTimestampMode(e.currentTarget.value as TimestampMode);
            setError(null);
          }}
        >
          <option value="unchanged">Unchanged</option>
          <option value="now">Set to current time</option>
          <option value="custom">Custom timestamp (UTC ISO-8601 or Unix seconds)</option>
          <option value="reference">Copy from reference file</option>
        </select>
      </label>

      <Show when={props.capabilities.set_mtime && timestampMode() === "custom"}>
        <label class="name-prompt__field">
          <span class="name-prompt__label">Modification time (UTC ISO-8601 or Unix seconds)</span>
          <input
            class="name-prompt__input"
            type="text"
            data-testid="attrs-mtime-input"
            placeholder="2026-01-15T12:30:00Z or 1700000000"
            value={mtimeInput()}
            onInput={(e) => {
              setMtimeInput(e.currentTarget.value);
              setError(null);
            }}
            autocomplete="off"
            spellcheck={false}
          />
        </label>
        <label class="name-prompt__field">
          <span class="name-prompt__label">Access time (optional; UTC ISO-8601 or Unix seconds)</span>
          <input
            class="name-prompt__input"
            type="text"
            data-testid="attrs-atime-input"
            placeholder="Leave blank to keep unchanged"
            value={atimeInput()}
            onInput={(e) => {
              setAtimeInput(e.currentTarget.value);
              setError(null);
            }}
            autocomplete="off"
            spellcheck={false}
          />
        </label>
      </Show>

      <Show when={props.capabilities.set_mtime && timestampMode() === "reference"}>
        <label class="name-prompt__field">
          <span class="name-prompt__label">Reference file path</span>
          <input
            class="name-prompt__input"
            type="text"
            data-testid="attrs-reference-path"
            value={referencePath()}
            onInput={(e) => {
              setReferencePath(e.currentTarget.value);
              setError(null);
            }}
            autocomplete="off"
            spellcheck={false}
          />
        </label>
      </Show>

      <label class="name-prompt__field">
        <span class="name-prompt__label">
          Read-only
          <Show when={!props.capabilities.set_windows_attrs}>{" — unsupported on this location"}</Show>
        </span>
        <select
          ref={(el) => {
            if (!firstControl && props.capabilities.set_windows_attrs) firstControl = el;
          }}
          class="name-prompt__input"
          data-testid="attrs-read-only"
          disabled={!props.capabilities.set_windows_attrs}
          value={readOnly()}
          onChange={(e) => {
            setReadOnly(e.currentTarget.value as TriState);
            setError(null);
          }}
        >
          <option value="unchanged">Unchanged</option>
          <option value="set">Set</option>
          <option value="clear">Clear</option>
        </select>
      </label>

      <label class="name-prompt__field">
        <span class="name-prompt__label">
          Hidden
          <Show when={!props.capabilities.set_windows_attrs}>{" — unsupported on this location"}</Show>
        </span>
        <select
          class="name-prompt__input"
          data-testid="attrs-hidden"
          disabled={!props.capabilities.set_windows_attrs}
          value={hidden()}
          onChange={(e) => {
            setHidden(e.currentTarget.value as TriState);
            setError(null);
          }}
        >
          <option value="unchanged">Unchanged</option>
          <option value="set">Set</option>
          <option value="clear">Clear</option>
        </select>
      </label>

      <label class="name-prompt__field">
        <span class="name-prompt__label">
          Archive
          <Show when={!props.capabilities.set_windows_attrs}>{" — unsupported on this location"}</Show>
        </span>
        <select
          class="name-prompt__input"
          data-testid="attrs-archive"
          disabled={!props.capabilities.set_windows_attrs}
          value={archive()}
          onChange={(e) => {
            setArchive(e.currentTarget.value as TriState);
            setError(null);
          }}
        >
          <option value="unchanged">Unchanged</option>
          <option value="set">Set</option>
          <option value="clear">Clear</option>
        </select>
      </label>

      <label class="name-prompt__field">
        <span class="name-prompt__label">
          POSIX mode (octal, e.g. 0644)
          <Show when={!props.capabilities.set_posix_mode}>{" — unsupported on this location"}</Show>
        </span>
        <input
          ref={(el) => {
            if (!firstControl && props.capabilities.set_posix_mode) firstControl = el;
          }}
          class="name-prompt__input"
          type="text"
          data-testid="attrs-posix-mode"
          disabled={!props.capabilities.set_posix_mode}
          placeholder="Leave blank to keep unchanged"
          value={posixModeInput()}
          onInput={(e) => {
            setPosixModeInput(e.currentTarget.value);
            setError(null);
          }}
          autocomplete="off"
          spellcheck={false}
        />
      </label>

      <label class="name-prompt__toggle">
        <input
          type="checkbox"
          data-testid="attrs-recursive"
          disabled={!anySupported()}
          checked={recursive()}
          onChange={(e) => setRecursive(e.currentTarget.checked)}
        />
        <span>Recurse into subdirectories (symlinks are never followed)</span>
      </label>

      <Show when={error()}>
        {(text) => (
          <span class="name-prompt__error" role="alert" data-testid="attrs-error">
            {text()}
          </span>
        )}
      </Show>

      <div class="name-prompt__actions">
        <button ref={cancelRef} type="button" class="name-prompt__btn" onClick={() => props.onCancel()}>
          Cancel
        </button>
        <button
          type="button"
          class="name-prompt__btn name-prompt__btn--primary"
          data-testid="attrs-submit"
          disabled={!anySupported()}
          onClick={() => submit()}
        >
          Apply
        </button>
      </div>
    </dialog>
  );
}
