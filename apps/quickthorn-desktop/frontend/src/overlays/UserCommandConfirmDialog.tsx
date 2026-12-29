import { Show, onMount } from "solid-js";
import type { ContextScope, UserCommandRunPlan } from "../generated/api";

export interface PendingUserCommandConfirm {
  plan: UserCommandRunPlan;
  scope?: ContextScope;
}

export interface UserCommandConfirmDialogProps {
  pending: PendingUserCommandConfirm;
  onConfirm: (pending: PendingUserCommandConfirm) => void;
  onCancel: () => void;
}

export function UserCommandConfirmDialog(props: UserCommandConfirmDialogProps) {
  let dialogEl: HTMLDialogElement | undefined;
  let cancelBtnEl: HTMLButtonElement | undefined;
  let dismissed = false;

  function dismiss() {
    if (dismissed) return;
    dismissed = true;
    if (dialogEl?.open) dialogEl.close();
    props.onCancel();
  }

  function confirm() {
    if (dismissed) return;
    dismissed = true;
    if (dialogEl?.open) dialogEl.close();
    props.onConfirm(props.pending);
  }

  onMount(() => {
    if (dialogEl && typeof dialogEl.showModal === "function" && !dialogEl.open) {
      dialogEl.showModal();
    } else if (dialogEl && !dialogEl.open) {
      dialogEl.setAttribute("open", "");
    }
    cancelBtnEl?.focus();
  });

  return (
    <dialog
      ref={dialogEl}
      class="shell-overlay"
      aria-modal="true"
      aria-label={`Confirm ${props.pending.plan.title}`}
      data-testid="user-command-confirm-dialog"
      onCancel={(event) => {
        event.preventDefault();
        dismiss();
      }}
      onClose={() => dismiss()}
    >
      <div class="shell-overlay__panel">
        <div class="shell-overlay__head">
          <h2 class="shell-overlay__title">Run {props.pending.plan.title}?</h2>
        </div>
        <div class="shell-overlay__body">
          <p class="appearance-choice__help">
            Program: <code>{props.pending.plan.program}</code>
          </p>
          <Show when={props.pending.plan.args.length > 0}>
            <p class="appearance-choice__help">
              Arguments: <code>{props.pending.plan.args.join(" ")}</code>
            </p>
          </Show>
          <Show when={props.pending.plan.cwd}>
            <p class="appearance-choice__help">
              Folder: <code>{props.pending.plan.cwd}</code>
            </p>
          </Show>
          <div class="settings-user-commands__bar">
            <button
              type="button"
              class="shell-overlay__btn shell-overlay__btn--primary"
              data-testid="user-command-confirm-run"
              onClick={confirm}
            >
              Run command
            </button>
            <button
              ref={cancelBtnEl}
              type="button"
              class="shell-overlay__btn"
              data-testid="user-command-confirm-cancel"
              onClick={dismiss}
            >
              Cancel
            </button>
          </div>
        </div>
      </div>
    </dialog>
  );
}
