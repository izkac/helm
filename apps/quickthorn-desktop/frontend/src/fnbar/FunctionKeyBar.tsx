/**
 * The bottom shortcut bar (V2-b D12, re-shaped by workspace-shell-redesign).
 *
 * DOM glue only: the button model is the pure {@link shortcutRosterButtons}
 * projection of the live command registry, and dispatch is the caller's
 * `onActivate` — which main.tsx routes through the same
 * execute-then-shell-overlay path the command palette uses, so a bar click
 * behaves exactly like the palette or the chord. The bar owns no file-panel,
 * registry, or keymap state.
 *
 * Under the redesign this is eight actions, not nine plus a menu: `find.start`
 * and the Settings/Help/Themes menu both live in the toolbar now
 * (`toolbar/Toolbar.tsx`, `toolbar/toolbarMenu.ts`), so they stay reachable
 * with the bar hidden via `ui.fn_bar_hidden`. The visible label is the short
 * compact title; the accessible name still carries the full live registry
 * title so screen readers hear "Copy to Other Pane", not "Copy". Test ids
 * remain `fnBarButtonTestId` so existing hooks (`fnbar-file-copy`, …) survive
 * the roster change.
 *
 * Real click behaviour is proven in `e2e/function-key-bar.spec.ts` (the shell
 * has no DOM-render unit harness; pure logic is covered in
 * `shortcutRoster.test.ts` / `trashAlias.test.ts`).
 */
import { For } from "solid-js";

import type { CommandInfo } from "../generated/api";
import { fnBarButtonTestId } from "./fnBar";
import {
  SHORTCUT_DESTRUCTIVE_COMMAND_ID,
  shortcutRosterButtonsForRoute,
  trashRouteUnavailableReason,
} from "./shortcutRoster";

export interface FunctionKeyBarProps {
  /** The live registry from `Query::Commands`; labels and caps derive from it. */
  commands: readonly CommandInfo[];
  /** Dispatch a command id through the shell's one gateway + routing. */
  onActivate: (id: string) => void;
  /** Active pane route kind so Trash shows F6/Shift+Delete meanings and disables F8. */
  routeKind?: "file" | "git_revision" | "network" | "server" | "unavailable" | "trash";
  /**
   * Ids the active pane's route makes unavailable, with the reason to show.
   * Core refuses them anyway; the bar must not offer them as enabled.
   */
  unavailableIds?: readonly string[];
  unavailableReason?: string;
}

export function FunctionKeyBar(props: FunctionKeyBarProps) {
  const buttons = () => shortcutRosterButtonsForRoute(props.commands, props.routeKind);

  const reasonFor = (id: string): string | undefined =>
    props.routeKind === "trash" ? trashRouteUnavailableReason(id) : props.unavailableReason;

  return (
    <div
      class="fnbar"
      role="toolbar"
      aria-label="Function keys"
      data-testid="function-key-bar"
    >
      <For each={buttons()}>
        {(button) => (
          <button
            type="button"
            class="fnbar__button"
            data-testid={fnBarButtonTestId(button.id)}
            aria-label={
              button.keyCap ? `${button.fullTitle} (${button.keyCap})` : button.fullTitle
            }
            title={
              props.unavailableIds?.includes(button.id) && reasonFor(button.id)
                ? `${button.fullTitle} · ${reasonFor(button.id)}`
                : button.keyCap
                  ? `${button.fullTitle} · ${button.keyCap}`
                  : button.fullTitle
            }
            disabled={props.unavailableIds?.includes(button.id)}
            aria-disabled={props.unavailableIds?.includes(button.id) ? "true" : undefined}
            onClick={() => props.onActivate(button.id)}
          >
            <span
              class="fnbar__cap"
              classList={{
                "fnbar__cap--danger":
                  button.id === SHORTCUT_DESTRUCTIVE_COMMAND_ID ||
                  button.id === "trash.purge",
              }}
              aria-hidden="true"
            >
              {button.keyCap}
            </span>
            <span class="fnbar__label">{button.compactTitle}</span>
          </button>
        )}
      </For>
    </div>
  );
}
