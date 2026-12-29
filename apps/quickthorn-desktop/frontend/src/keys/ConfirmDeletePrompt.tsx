/**
 * The permanent-delete / trash confirmation prompt — DOM glue only, shared by
 * both `file.delete_permanent` and `file.trash` (`confirmableDeleteCommand`).
 *
 * Every decision this prompt makes lives in `keys/confirmDelete.ts` (which
 * `vitest` can test — this file it cannot: the suite is `environment: "node"`),
 * including which of the two commands' wording to show
 * (`confirmDeleteWording`, keyed on `props.request.commandId`). What is here
 * is the dialog itself and its keyboard wiring.
 *
 * # Keyboard-first, because that is how the user got here
 *
 * The chord that raises this prompt is a keyboard chord, so a prompt that
 * could only be clicked would be worse than the dead chord it replaces. A
 * native `<dialog>` opened with `showModal()` gives Esc, a focus trap and
 * top-layer stacking without hand-rolling any of them (same D8 reasoning as
 * `IntroOverlay` / the other shell overlays), and:
 *
 * - **Enter** confirms, **Esc** (native `cancel` → `close`) dismisses, and the
 *   dialog takes focus on mount so both work with no pointer and no Tab.
 * - Focus lands on the default Delete button, so the visible focus ring is on
 *   the action Enter will take rather than around the whole dialog (UX-14).
 *   Enter therefore still means Delete. The Enter handler steps aside when a
 *   button is focused, leaving the native activation to speak; on the dialog
 *   or the target list it accepts, as before.
 * - Left/Right cycle the action buttons in display order, starting from the
 *   default Delete action when focus is still on the dialog or target list.
 *   On a trash prompt "Delete permanently" stands apart, at the far left, so
 *   it is never the button next to Delete (UX-14).
 * - The scrolling target region is a Tab stop, so the arrow keys can reach the
 *   rest of a long list. Chords are suppressed while this is open
 *   (`overlays/suppress.ts`), so those arrows cannot also drive the panes.
 *
 * # What it shows
 *
 * `target` is core's own display form — up to five paths, comma-joined, or
 * core's "N items in <folder>" summary past that — rendered as sent; the shell
 * never abridges or re-counts it. `reason`, when core sent one,
 * gets the same whole-and-unelided treatment — it is what makes a `file.trash`
 * prompt honest about a target the OS trash could not take (ADR-0029).
 */
import { createSignal, onMount, Show } from "solid-js";

import { PHOSPHOR_VIEWBOX, phosphorPaths } from "../icons/phosphor";
import { closeShellDialog } from "../overlays/dialog";
import {
  confirmDeleteReasonText,
  confirmDeleteTargetText,
  confirmDeleteWording,
  offersPermanentDelete,
  openConfirmDeletePrompt,
  type ConfirmDeleteRequest,
} from "./confirmDelete";

export interface ConfirmDeletePromptProps {
  request: ConfirmDeleteRequest;
  /** Confirmed — the shell re-issues the same delete (`ConfirmDeleteGate`). */
  onAccept: () => void;
  /** "Delete permanently" on a trash prompt (`offersPermanentDelete`). */
  onAcceptPermanent: () => void;
  /** Dismissed — nothing is dispatched at all. */
  onDismiss: () => void;
}

export function ConfirmDeletePrompt(props: ConfirmDeletePromptProps) {
  let dialogRef: HTMLDialogElement | undefined;
  let acceptRef: HTMLButtonElement | undefined;
  /** Set before `.close()` so the single `onClose` path can tell an
   *  acceptance from a dismissal — same idiom as `LocationsOverlay`. */
  let accepted: "no" | "yes" | "permanent" = "no";
  /** True from the first Enter/click onward: `close()` fires its `close`
   *  event asynchronously, so a second Enter can still reach this handler
   *  after the first has decided. One prompt, one answer. */
  let answered = false;
  /** Tracks which action Enter will trigger right now so the `Enter` keycap
   *  stays attached to the accept button only while focus is on it (or on the
   *  dialog/body, where Enter also confirms). Moving focus to Cancel or the
   *  secondary Delete permanently button hides the cap so it never lies. */
  const [focusedAction, setFocusedAction] = createSignal<"accept" | "cancel" | "permanent">("accept");

  onMount(() => {
    // Modal *and* focused, as one tested decision (`confirmDelete.ts`) rather
    // than two lines here that `environment: "node"` cannot see. Focus is
    // explicit, not left to the UA's "first focusable descendant" rule — that
    // would put it on Cancel or Delete permanently.
    openConfirmDeletePrompt(dialogRef, acceptRef);
  });

  function answer(accept: "no" | "yes" | "permanent") {
    if (answered) return;
    answered = true;
    accepted = accept;
    closeShellDialog(dialogRef);
  }

  function onDialogClose() {
    // Esc closes the dialog without going through `answer` — the native
    // cancel path is a dismissal, and must dispatch nothing.
    if (accepted === "yes") {
      props.onAccept();
    } else if (accepted === "permanent") {
      props.onAcceptPermanent();
    } else {
      props.onDismiss();
    }
  }

  function onKeyDown(event: KeyboardEvent) {
    if (
      (event.key === "ArrowLeft" || event.key === "ArrowRight") &&
      !event.ctrlKey && !event.altKey && !event.metaKey && !event.isComposing
    ) {
      const buttons = Array.from(dialogRef?.querySelectorAll<HTMLButtonElement>(
        ".shell-overlay__actions button:not(:disabled)",
      ) ?? []);
      if (buttons.length === 0) return;
      const focused = buttons.indexOf(document.activeElement as HTMLButtonElement);
      const current = focused === -1 ? buttons.length - 1 : focused;
      const direction = event.key === "ArrowLeft" ? -1 : 1;
      event.preventDefault();
      event.stopPropagation();
      buttons[(current + direction + buttons.length) % buttons.length]?.focus();
      return;
    }
    if (event.key !== "Enter") {
      return;
    }
    // A focused button owns its own Enter (native activation) — see header.
    if (event.target instanceof HTMLButtonElement) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    answer("yes");
  }

  // Keyed on the command id, not the target/reason — see `confirmDelete.ts`'s
  // `confirmDeleteWording` for why. Solid derives this per render off
  // `props.request`, same as `confirmDeleteTargetText` below.
  const wording = () => confirmDeleteWording(props.request.commandId, props.request.reason);

  return (
    <dialog
      ref={dialogRef}
      class="shell-overlay confirm-delete"
      classList={{
        "confirm-delete--danger": wording().danger,
        "confirm-delete--trash": !wording().danger,
      }}
      data-testid="confirm-delete-prompt"
      data-delete-mode={wording().danger ? "permanent" : "trash"}
      tabIndex={-1}
      aria-label={wording().title}
      onClose={onDialogClose}
      onFocus={(event) => {
        if (event.target === event.currentTarget) setFocusedAction("accept");
      }}
      onKeyDown={onKeyDown}
    >
      <header
        class="shell-overlay__header confirm-delete__header"
        classList={{ "confirm-delete__header--danger": wording().danger }}
      >
        <div class="confirm-delete__title-row">
          <span
            class="confirm-delete__icon"
            classList={{
              "confirm-delete__icon--danger": wording().danger,
              "confirm-delete__icon--trash": !wording().danger,
            }}
            aria-hidden="true"
          >
            <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
              <path d={wording().danger ? phosphorPaths.warning : phosphorPaths.arrowCounterClockwise} />
            </svg>
          </span>
          <h2 class="shell-overlay__title">{wording().title}</h2>
          <span
            class="confirm-delete__badge"
            classList={{
              "confirm-delete__badge--danger": wording().danger,
              "confirm-delete__badge--trash": !wording().danger,
            }}
            data-testid="confirm-delete-badge"
          >
            {wording().badge}
          </span>
        </div>
        <p
          class="confirm-delete__warning"
          classList={{ "confirm-delete__warning--danger": wording().danger }}
          data-testid="confirm-delete-warning"
        >
          {wording().warning}
        </p>
        <p class="shell-overlay__hint" data-testid="confirm-delete-hint">
          {wording().hint}
        </p>
      </header>
      <div
        class="shell-overlay__body"
        tabIndex={0}
        aria-label="What would be deleted"
        onFocus={(event) => {
          if (event.target === event.currentTarget) setFocusedAction("accept");
        }}
      >
        <p class="confirm-delete__targets" data-testid="confirm-delete-target">
          {confirmDeleteTargetText(props.request.target)}
        </p>
        {/* Core's own explanation of the refusal — shown whole, exactly like
            `target` above. This is what makes a `file.trash` prompt honest
            when core's fallback would permanently delete some of the named
            paths (ADR-0029). */}
        <Show when={confirmDeleteReasonText(props.request.commandId, props.request.reason)}>
          {(reason) => (
            <p class="confirm-delete__reason" data-testid="confirm-delete-reason">
              {reason()}
            </p>
          )}
        </Show>
      </div>
      {/* Both buttons carry a `data-testid` for the same reason the prompt
          and its target do (group 7): `e2e/config-ui-delete.spec.ts` has to be
          able to *dismiss* this prompt, and the keyboard route it would
          otherwise use — Esc — is a native `<dialog>` cancel, i.e. a default
          action no synthetic event can trigger (see that spec's header). */}
      <div class="shell-overlay__actions">
        <Show when={offersPermanentDelete(props.request.commandId, props.request.reason)}>
          <button
            type="button"
            class="shell-overlay__btn shell-overlay__btn--danger confirm-delete__permanent"
            data-testid="confirm-delete-permanent"
            onFocus={() => setFocusedAction("permanent")}
            onClick={() => answer("permanent")}
          >
            Delete permanently
          </button>
        </Show>
        <button
          type="button"
          class="shell-overlay__btn"
          data-testid="confirm-delete-cancel"
          onFocus={() => setFocusedAction("cancel")}
          onClick={() => answer("no")}
        >
          Cancel
        </button>
        <button
          ref={acceptRef}
          type="button"
          class="shell-overlay__btn confirm-delete__accept"
          classList={{
            "shell-overlay__btn--primary": !wording().danger,
            "shell-overlay__btn--danger": wording().danger,
            "confirm-delete__accept--danger": wording().danger,
          }}
          data-testid="confirm-delete-accept"
          onFocus={() => setFocusedAction("accept")}
          onClick={() => answer("yes")}
        >
          <span>{wording().acceptLabel}</span>
          <Show when={focusedAction() === "accept"}>
            <kbd class="confirm-delete__keycap" aria-hidden="true">Enter</kbd>
          </Show>
        </button>
      </div>
    </dialog>
  );
}
