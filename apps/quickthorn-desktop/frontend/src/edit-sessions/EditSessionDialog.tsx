import { createSignal, For, onMount, Show } from "solid-js";
import type { EditSessionSnapshot } from "../generated/api";
import { displayPathText } from "../nativePath";
import { closeShellDialog, restoreDialogFocus } from "../overlays/dialog";
import { trapTabFocus } from "../overlays/focusTrap";
import { closeEditSession, discardEditSession, EDIT_SESSION_STATES, syncEditSession } from "./editSessions";

type SessionAction = () => Promise<void>;

interface SessionRowProps {
  session: EditSessionSnapshot;
  busy: boolean;
  onAction: (action: SessionAction) => void;
  onKeepLocal: () => void;
}

function EditSessionRow(props: SessionRowProps) {
  const state = () => props.session.state;
  const badge = () => EDIT_SESSION_STATES[state()];
  const conflict = () => state() === "conflict";
  const needsSaveBack = () => state() === "modified_pending_sync" || state() === "sync_failed" || state() === "recovered_dirty";
  const source = () => props.session.source_path ?? "Original file unknown";
  return (
    <li class="edit-session-row">
      <div class="edit-session-row__heading">
        <strong>{displayPathText(source())}</strong>
        <span class="edit-session-badge" data-tone={badge().tone}>{badge().label}</span>
      </div>
      <p>Local copy: <code>{displayPathText(props.session.temp_path)}</code></p>
      <Show when={props.session.last_error}>
        {error => <p class="edit-session-row__error">{displayPathText(error())}</p>}
      </Show>
      <Show when={conflict()}>
        <p>The remote file or archive changed since you opened it. Overwriting replaces the current source with your local copy.</p>
      </Show>
      <div class="edit-session-actions">
        <Show when={state() === "clean"}>
          <button type="button" class="shell-overlay__btn" disabled={props.busy}
            onClick={() => props.onAction(() => closeEditSession(props.session.id))}>Close session</button>
        </Show>
        <Show when={needsSaveBack()}>
          <button type="button" class="shell-overlay__btn shell-overlay__btn--primary" disabled={props.busy}
            onClick={() => props.onAction(() => syncEditSession(props.session.id))}>Upload / Re-pack changes</button>
        </Show>
        <Show when={conflict()}>
          <button type="button" class="shell-overlay__btn shell-overlay__btn--danger" disabled={props.busy}
            onClick={() => props.onAction(() => syncEditSession(props.session.id, true))}>Overwrite remote</button>
        </Show>
        <Show when={needsSaveBack() || conflict()}>
          <button type="button" class="shell-overlay__btn" disabled={props.busy}
            onClick={() => props.onAction(() => discardEditSession(props.session.id))}>Discard local changes</button>
          <button type="button" class="shell-overlay__btn" onClick={props.onKeepLocal}>Keep local copy</button>
        </Show>
      </div>
    </li>
  );
}

export function EditSessionDialog(props: {
  sessions: readonly EditSessionSnapshot[];
  onRefresh: () => Promise<void>;
  onClose: () => void;
}) {
  let dialog: HTMLDialogElement | undefined;
  let closeButton: HTMLButtonElement | undefined;
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string>();
  const dismiss = () => closeShellDialog(dialog);

  onMount(() => {
    dialog?.showModal();
    closeButton?.focus();
  });

  async function runAction(action: SessionAction) {
    if (busy()) return;
    setBusy(true);
    setError(undefined);
    try {
      await action();
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      await props.onRefresh();
      setBusy(false);
      restoreDialogFocus(dialog, () => closeButton);
    }
  }

  return (
    <dialog
      ref={dialog}
      class="shell-overlay edit-session-dialog"
      aria-labelledby="edit-session-dialog-title"
      onClose={props.onClose}
      onCancel={(event) => { event.preventDefault(); dismiss(); }}
      onKeyDown={(event) => { event.stopPropagation(); trapTabFocus(dialog, event); }}
    >
      <header class="shell-overlay__header">
        <h2 class="shell-overlay__title" id="edit-session-dialog-title">Edit Sessions</h2>
        <p class="shell-overlay__hint">Review changes to remote files and archives. Closing this dialog keeps your local copies.</p>
      </header>
      <div class="shell-overlay__body">
        <Show when={error()}>{text => <p class="shell-overlay__error" role="alert">{displayPathText(text())}</p>}</Show>
        <Show when={props.sessions.length > 0} fallback={<p>No active edit sessions.</p>}>
          <ul class="edit-session-list">
            <For each={props.sessions}>
              {session => <EditSessionRow session={session} busy={busy()} onAction={runAction} onKeepLocal={dismiss} />}
            </For>
          </ul>
        </Show>
      </div>
      <footer class="edit-session-dialog__footer">
        <button ref={closeButton} type="button" class="shell-overlay__btn" onClick={dismiss}>Close dialog</button>
      </footer>
    </dialog>
  );
}
