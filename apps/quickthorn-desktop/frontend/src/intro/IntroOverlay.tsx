/**
 * First-run keymap intro (`first-run-intro` spec) — a native `<dialog>`
 * mounted only while `first_run_seen = false` (D8: `showModal()` gives Esc
 * handling, focus trapping, and top-layer stacking for free; `NamePrompt`'s
 * `role="dialog"` div is a different, deliberately un-refactored pattern —
 * see that component's own header).
 *
 * Content is built entirely from a live `Query::Commands` answer, grouped
 * and ordered by `../intro/registry.ts`'s pure functions — never a
 * hard-coded binding string. Rendering from the registry is the difference
 * between an intro and a lie: a static screenshot of bindings is stale the
 * day a binding changes.
 *
 * Dismissal (Esc, Enter, the button) converges on one path: every trigger
 * calls the dialog's own `.close()`, and the single `close` listener below
 * is what actually dispatches `UpdateSettings`. Esc's native handling
 * closes the dialog the same way (fires `cancel` then `close`), so it needs
 * no separate handler here — it already lands on the same listener. That
 * convergence is also what lets the task 8.3 autorun drive dismissal for
 * real: `exposeClose` hands the parent the exact function the button's
 * `onClick` calls, so autorun triggers the identical dismissal path a user
 * pressing Esc or the button would, not a shortcut around it.
 */
import { createResource, For, onMount, Show } from "solid-js";

import { query } from "../api";
import { dispatch } from "../coreCommandGateway";
import type { CommandInfo, QueryResult } from "../generated/api";
import {
  buildDismissalCommand,
  formatBindingsForIntro,
  groupCommandsForIntro,
  hasFunctionKeyBinding,
} from "./registry";

export interface IntroOverlayProps {
  /** Called once the settings write for dismissal has been attempted (it
   *  runs regardless of whether the write succeeded — see the `close`
   *  listener below for why staying open on a failed write would be
   *  worse). The parent unmounts this component in response. */
  onDismissed: () => void;
  /** Hands the parent the dialog's own `close()`, bound, so
   *  `QUICKTHORN_UI_AUTORUN=intro` (task 8.3) can drive the same dismissal path a
   *  real Esc/Enter/button press drives instead of writing the settings
   *  flag itself. Optional: production interactive use never calls it. */
  exposeClose?: (close: () => void) => void;
}

/** Ask core for every registered command, unfiltered — the whole registry,
 *  same call shape as `commands_snapshot`'s "no query" case in
 *  `quickthorn-core::dispatch`. */
async function loadCommands(): Promise<CommandInfo[]> {
  const result: QueryResult = await query({ Commands: { query: null } });
  if (!("Commands" in result)) {
    throw new Error(`expected a Commands result, got ${Object.keys(result)[0]}`);
  }
  return result.Commands;
}

const HINT_READY =
  "Every binding below is read live from the loaded keymap — press Esc, Enter, or Dismiss to continue.";
const HINT_LOADING = "Loading the live keymap — press Esc, Enter, or Dismiss to continue.";
const HINT_ERROR = "Could not load the live keymap — press Esc, Enter, or Dismiss to continue.";

export function IntroOverlay(props: IntroOverlayProps) {
  const [commands] = createResource(loadCommands);
  let dialogRef: HTMLDialogElement | undefined;

  onMount(() => {
    dialogRef?.showModal();
    if (dialogRef) {
      props.exposeClose?.(() => dialogRef?.close());
    }
  });

  /**
   * The header hint text, matching whatever the body below it is actually
   * showing — "read live from the loaded keymap" is false advertising while
   * there is nothing below yet (loading) or the load failed (error), so the
   * copy has to track the same three states the body switches on.
   *
   * `commands.error` is checked before `commands()` for the same reason the
   * body's `<Show>` does below: reading an errored resource's accessor
   * throws, and `?:`'s short-circuit means `commands()` is never evaluated
   * once `commands.error` is truthy.
   */
  function commandsHint(): string {
    if (commands.error) return HINT_ERROR;
    return commands() ? HINT_READY : HINT_LOADING;
  }

  /**
   * The one real dismissal path. Fires for every trigger: Esc (the
   * browser's native `<dialog>` handling closes it, which raises this same
   * `close` event), Enter (this component's own keydown handler below
   * calls `.close()`), the button (`onClick` calls `.close()`), and the
   * task 8.3 autorun (via `exposeClose`).
   *
   * Dispatches regardless of outcome and still calls `onDismissed` on
   * failure: a settings-store error here is exceedingly unlikely (a local
   * TOML write), and trapping the user behind a dialog that refuses to
   * close because a background write failed would be worse than the intro
   * simply reappearing on the next launch — the honest consequence of the
   * flag never having been persisted.
   */
  async function onClose() {
    try {
      await dispatch(buildDismissalCommand());
    } catch (err) {
      console.error("could not persist first_run_seen on intro dismissal", err);
    } finally {
      props.onDismissed();
    }
  }

  /** Native `<dialog>` does not close on Enter by itself (that is only
   *  `<form method="dialog">`'s behavior) — routed through `.close()` like
   *  the button, so it lands on the same `onClose` listener rather than
   *  duplicating the dispatch here. */
  function onKeyDown(event: KeyboardEvent) {
    if (event.key === "Enter") {
      event.preventDefault();
      dialogRef?.close();
    }
  }

  return (
    <dialog
      ref={dialogRef}
      class="intro-overlay"
      aria-label="Keymap introduction"
      onClose={() => void onClose()}
      onKeyDown={onKeyDown}
    >
      <header class="intro-overlay__header">
        <h2 class="intro-overlay__title">Quickthorn keymap</h2>
        <p class="intro-overlay__hint">{commandsHint()}</p>
      </header>
      <div class="intro-overlay__body">
        {/* `commands.error` is read first, and separately from `commands()`:
            same contract `main.tsx`'s `workspace.error` check documents —
            the resource accessor throws its stored error when read
            reactively (Solid's Suspense-oriented contract), so evaluating
            it inside `Show`'s `when` before checking `.error` would let a
            failed `Query::Commands` propagate straight to the top-level
            `ErrorBoundary`. That would unmount this dialog along with the
            rest of the app — and with it the only button that can ever
            write `first_run_seen`, since the workspace never remounts on
            its own. A degraded body (this message, still inside a dialog
            whose Dismiss button and `close` listener are untouched) keeps
            dismissal reachable even when the registry query fails. */}
        <Show
          when={commands.error}
          fallback={
            <Show
              when={commands()}
              fallback={<p class="intro-overlay__loading">Loading commands…</p>}
            >
              {(list) => (
                <For each={groupCommandsForIntro(list())}>
                  {(group) => (
                    <section class="intro-overlay__group">
                      <h3 class="intro-overlay__category">{group.category}</h3>
                      <ul class="intro-overlay__commands">
                        <For each={group.commands}>
                          {(command) => (
                            <li
                              class="intro-overlay__command"
                              classList={{
                                "intro-overlay__command--fkey": hasFunctionKeyBinding(
                                  command.bindings,
                                ),
                              }}
                            >
                              <span class="intro-overlay__command-title">{command.title}</span>
                              <span class="intro-overlay__command-bindings">
                                {formatBindingsForIntro(command.bindings)}
                              </span>
                            </li>
                          )}
                        </For>
                      </ul>
                    </section>
                  )}
                </For>
              )}
            </Show>
          }
        >
          {(err) => (
            <p class="intro-overlay__error">
              Could not load the live keymap ({err() instanceof Error ? err().message : String(err())}).
              You can still dismiss this intro.
            </p>
          )}
        </Show>
      </div>
      <div class="intro-overlay__actions">
        <button
          type="button"
          class="intro-overlay__btn intro-overlay__btn--primary"
          onClick={() => dialogRef?.close()}
        >
          Dismiss
        </button>
      </div>
    </dialog>
  );
}
