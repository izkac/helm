/**
 * Confirmation dialog shown before staging files that already have both staged
 * and unstaged edits (`git-stage-and-worktrees`).
 */
import { For, onMount } from "solid-js";
import type { GitStageConfirmationPrompt } from "../generated/api";

export function GitStageConfirmDialog(props: {
  prompt: GitStageConfirmationPrompt;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  let dialog: HTMLDialogElement | undefined;

  onMount(() => {
    dialog?.showModal();
  });

  return (
    <dialog
      ref={dialog}
      class="shell-overlay"
      data-testid="git-stage-confirm-dialog"
      aria-label="Replace staged edits"
      onCancel={(event) => {
        event.preventDefault();
        props.onCancel();
      }}
    >
      <header class="shell-overlay__header">
        <h2 class="shell-overlay__title">Replace staged edits?</h2>
      </header>
      <div class="shell-overlay__body">
        <p>{props.prompt.message}</p>
        <ul class="shell-overlay__list" aria-label="Files with staged and unstaged edits">
          <For each={props.prompt.overwrite_files}>
            {(file) => <li class="shell-overlay__row">{file}</li>}
          </For>
        </ul>
        <p class="shell-overlay__hint">{props.prompt.undo_notice}</p>
      </div>
      <footer class="shell-overlay__actions">
        <button
          type="button"
          class="shell-overlay__btn"
          data-testid="git-stage-confirm-cancel"
          onClick={() => props.onCancel()}
        >
          Cancel
        </button>
        <button
          type="button"
          class="shell-overlay__btn shell-overlay__btn--primary"
          data-testid="git-stage-confirm-accept"
          onClick={() => props.onConfirm()}
        >
          Replace staged
        </button>
      </footer>
    </dialog>
  );
}
