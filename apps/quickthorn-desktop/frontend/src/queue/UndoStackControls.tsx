/**
 * Redo and the stack summary of the one global undo action
 * (multi-step-undo-and-redo 3.2).
 *
 * Redo is the second half of the action Undo already is, not a second
 * concept: it reads the same `Query::Undo` answer, through the same
 * presentation rules (`activityRow.ts`), on the same two surfaces. It reuses
 * the Undo control's classes on each surface so both look and size alike.
 *
 * The summary lists the next steps under each control's explanation, in the
 * tooltip that hover and keyboard focus show and that `aria-describedby`
 * reads to a screen reader.
 */
import { For, Show } from "solid-js";

import type { UndoInfo } from "../generated/api";
import { PHOSPHOR_VIEWBOX, phosphorPaths } from "../icons/phosphor";
import { canActivateRedo, redoPresentation } from "./activityRow";
import { stackSummary, type StackSide } from "./undoStackSummary";

/** The next steps on one side of the stack, and how many there are. */
export function StackSummary(props: { undo: UndoInfo | undefined; side: StackSide }) {
  const view = () => stackSummary(props.undo, props.side);
  return (
    <Show when={view().depth}>
      {(depth) => (
        <span class="undo-stack-summary" data-testid={`${props.side}-stack-summary`}>
          {" "}
          <span class="undo-stack-summary__depth">{depth()}</span>
          <For each={view().entries}>
            {(entry) => (
              <span
                class="undo-stack-summary__entry"
                classList={{ "undo-stack-summary__entry--blocked": entry.blocked }}
              >
                {" "}
                {entry.text}
              </span>
            )}
          </For>
          <Show when={view().more}>
            {(more) => <span class="undo-stack-summary__more"> {more()}</span>}
          </Show>
        </span>
      )}
    </Show>
  );
}

/** A control's tooltip: its explanation, then the steps behind it. */
export function StepTooltip(props: { id: string; explanation: string; undo: UndoInfo | undefined; side: StackSide }) {
  return (
    <span id={props.id} class="activity-row__undo-tooltip" role="tooltip">
      {props.explanation}
      <StackSummary undo={props.undo} side={props.side} />
    </span>
  );
}

const SURFACES = {
  band: { button: "activity-row__undo-button", ready: "activity-row__undo-button--ready", id: "global-redo" },
  drawer: { button: "job-panel__footer-undo", ready: "job-panel__footer-undo--ready", id: "drawer-redo" },
} as const;

/**
 * Global Redo beside Undo. Disabled states stay focusable (`aria-disabled`)
 * so their reason can be read; activation dispatches only when core says Ready.
 */
export function RedoControl(props: { undo: UndoInfo | undefined; onRedo: () => void; surface: keyof typeof SURFACES }) {
  const redo = () => redoPresentation(props.undo);
  const surface = () => SURFACES[props.surface];
  const tooltipId = () => `${surface().id}-explanation`;
  return (
    <span class="activity-row__undo-control">
      <button
        type="button"
        class={surface().button}
        classList={{ [surface().ready]: redo().enabled }}
        data-testid={surface().id}
        aria-disabled={!redo().enabled}
        aria-label={redo().explanation}
        aria-describedby={tooltipId()}
        title={redo().explanation}
        onClick={() => {
          if (canActivateRedo(props.undo)) props.onRedo();
        }}
      >
        <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
          <path d={phosphorPaths.arrowClockwise} />
        </svg>
        <span>Redo</span>
      </button>
      <StepTooltip id={tooltipId()} explanation={redo().explanation} undo={props.undo} side="redo" />
    </span>
  );
}
