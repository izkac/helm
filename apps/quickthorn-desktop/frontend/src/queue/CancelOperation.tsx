import { onMount } from "solid-js";
import { closeShellDialog } from "../overlays/dialog";

export function CancelOperation(props: { title: string; onAnswer: (confirmed: boolean) => void }) {
  let dialog: HTMLDialogElement | undefined;
  let confirmed = false;
  onMount(() => dialog?.showModal());
  return (
    <dialog ref={dialog} class="shell-overlay cancel-operation" aria-labelledby="stop-operation-title"
      onClose={() => props.onAnswer(confirmed)}>
      <h2 id="stop-operation-title">Cancel operation?</h2>
      <p>{props.title}</p>
      <p>Quickthorn will stop the remaining work. Changes already made will stay in place.</p>
      <div class="shell-overlay__actions">
        <button type="button" class="shell-overlay__btn" onClick={() => closeShellDialog(dialog)}>Go back</button>
        <button type="button" class="shell-overlay__btn shell-overlay__btn--danger"
          onClick={() => { confirmed = true; closeShellDialog(dialog); }}>Cancel operation</button>
      </div>
    </dialog>
  );
}
