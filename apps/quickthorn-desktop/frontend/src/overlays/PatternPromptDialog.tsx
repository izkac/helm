/**
 * Select / Deselect by pattern dialog (`select.pattern` Num +,
 * `select.pattern_deselect` Num - — UX-02).
 *
 * Prefills the last pattern (else `*.*`) with the text selected so typing
 * replaces it. Up/Down in the field step through this session's recent
 * patterns; a recent pattern can also be clicked. Enter applies, Esc
 * cancels. Focus going back to the active pane after close is the shell's
 * active-pane focus invariant (`panel/activePaneFocus.ts`).
 */
import { OperationHeader, useOperationDialog } from "../keys/OperationDialog";
import { createSignal, For, onMount, Show } from "solid-js";

import { trapTabFocus } from "./focusTrap";
import { confirmedPatternArgs, initialPattern, patternHistory, patternPromptTitle } from "./patternPrompt";

export interface PatternPromptProps {
  commandId: string;
  onConfirm: (pattern: string) => void;
  onCancel: () => void;
}

export function PatternPrompt(props: PatternPromptProps) {
  const recent = patternHistory();
  const [value, setValue] = createSignal(initialPattern());
  // -1 = the prefill; 0.. = an entry of `recent`.
  let historyIndex = recent.length > 0 && recent[0] === value() ? 0 : -1;
  let inputRef: HTMLInputElement | undefined;
  let container!: HTMLDialogElement;
  useOperationDialog(() => container, () => props.onCancel());

  onMount(() => {
    inputRef?.focus();
    inputRef?.select();
  });

  function submit(raw = value()) {
    const args = confirmedPatternArgs(raw);
    if (args == null) return;
    props.onConfirm(args.pattern);
  }

  function showHistory(step: 1 | -1) {
    const next = historyIndex + step;
    const pattern = recent[next];
    if (next < 0 || pattern === undefined) return;
    historyIndex = next;
    setValue(pattern);
    if (inputRef != null) {
      inputRef.value = pattern;
      inputRef.select();
    }
  }

  function onKeyDown(event: KeyboardEvent) {
    event.stopPropagation();
    if (event.isComposing || event.keyCode === 229) return;
    trapTabFocus(container, event);
    if (event.key === "Escape") {
      event.preventDefault();
      props.onCancel();
      return;
    }
    if (event.target !== inputRef) return;
    if (event.key === "Enter") {
      event.preventDefault();
      submit();
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      showHistory(event.key === "ArrowDown" ? 1 : -1);
    }
  }

  return (
    <dialog
      ref={container}
      class="name-prompt"
      role="dialog"
      aria-modal="true"
      aria-label={patternPromptTitle(props.commandId)}
      data-testid="pattern-prompt"
      onKeyDown={onKeyDown}
    >
      <OperationHeader icon="selection" title={patternPromptTitle(props.commandId)} />
      <label class="name-prompt__field">
        <span class="name-prompt__label">Pattern (* and ? wildcards; plain text matches part of a name)</span>
        <input
          ref={inputRef}
          class="name-prompt__input"
          type="text"
          data-testid="pattern-prompt-input"
          value={value()}
          onInput={(e) => setValue(e.currentTarget.value)}
          autocomplete="off"
          spellcheck={false}
        />
      </label>
      <Show when={recent.length > 0}>
        <div class="name-prompt__field" role="group" aria-label="Recent patterns">
          <span class="name-prompt__label">Recent (Up/Down)</span>
          <div class="name-prompt__actions name-prompt__recent">
            <For each={recent}>
              {(pattern) => (
                <button type="button" class="name-prompt__btn" data-testid="pattern-prompt-recent" onClick={() => submit(pattern)}>
                  {pattern}
                </button>
              )}
            </For>
          </div>
        </div>
      </Show>
      <div class="name-prompt__actions">
        <button type="button" class="name-prompt__btn" onClick={() => props.onCancel()}>
          Cancel
        </button>
        <button type="button" class="name-prompt__btn name-prompt__btn--primary" onClick={() => submit()}>
          {props.commandId === "select.pattern_deselect" ? "Deselect" : "Select"}
        </button>
      </div>
    </dialog>
  );
}
