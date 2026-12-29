import { OperationHeader, useOperationDialog } from "./OperationDialog";
import { createSignal, onMount, Show } from "solid-js";
import { displayPath } from "../nativePath";
import type { ArchivePasswordDecision } from "../generated/api";
import { archivePasswordFailure, type ArchivePasswordPrompt } from "./archivePasswords";
import { handleArgumentPromptKey } from "./argumentPromptKeys";

export function ArchivePasswordDialog(props: ArchivePasswordPrompt) {
  const [error, setError] = createSignal(props.rejected ? "That password is incorrect. Try again." : "");
  const [busy, setBusy] = createSignal(false);
  let input!: HTMLInputElement;
  let dialog!: HTMLDialogElement;

  useOperationDialog(() => dialog, () => void submit("Cancel"));
  onMount(() => input.focus());

  async function submit(decision: ArchivePasswordDecision) {
    if (busy()) return;
    if (decision === "Retry" && !input.value) {
      setError("Enter the archive password.");
      input.focus();
      return;
    }
    const password = decision === "Retry" ? input.value : undefined;
    input.value = "";
    setBusy(true);
    setError("");
    try {
      await props.answer(decision, password);
    } catch (failure) {
      setError(archivePasswordFailure(failure));
      queueMicrotask(() => input.focus());
    } finally {
      setBusy(false);
    }
  }

  return (
    <dialog ref={dialog} class="name-prompt archive-password-dialog" aria-modal="true" aria-label="Archive password"
      data-testid="archive-password-dialog" aria-busy={busy()}
      onKeyDown={event => handleArgumentPromptKey(event, dialog, () => void submit("Cancel"), () => void submit("Retry"))}>
      <OperationHeader icon="lock" title={props.create ? "Password for new archive" : "Unlock archive"} />
      <p class="name-prompt__label">{displayPath(props.archive)}</p>
      <label class="name-prompt__field">
        <span class="name-prompt__label">Password</span>
        <input ref={input} class="name-prompt__input" type="password" autocomplete="off" spellcheck={false}
          disabled={busy()} aria-invalid={Boolean(error())} aria-describedby="archive-password-help archive-password-error" />
      </label>
      <p class="name-prompt__label" id="archive-password-help">Quickthorn keeps the password only in memory.</p>
      <p id="archive-password-error" role="alert" class="shell-overlay__error" hidden={!error()}>{error()}</p>
      <div class="name-prompt__actions">
        <button type="button" class="name-prompt__btn" disabled={busy()} onClick={() => void submit("Cancel")}>Cancel</button>
        <Show when={props.skip}>
          <button type="button" class="name-prompt__btn" disabled={busy()} onClick={() => void submit("SkipEncrypted")}>Skip encrypted files</button>
        </Show>
        <button type="button" class="name-prompt__btn name-prompt__btn--primary" disabled={busy()} onClick={() => void submit("Retry")}>
          {props.create ? "Continue packing" : "Unlock and retry"}
        </button>
      </div>
    </dialog>
  );
}
