import { createMemo, createSignal, onCleanup, Show } from "solid-js";

import { findFooterLabel, findViewState, type FindController } from "./find";

interface FindBackgroundStatusProps {
  /** The workspace's one Find controller (the hidden dialog's). */
  controller: FindController;
  /** Show the Find dialog again, with the state it was hidden with. */
  onReopen: () => void;
}

/**
 * The compact background-search status in the statusbar while the Find
 * dialog is hidden (workspace-find-redesign task 4.1; FIND.md "Close dialog
 * / X / Escape"). It says where the search stands in the dialog's own footer
 * words — Searching / Stopped / Complete, with the hit and scanned counts —
 * from the controller's rows-free `Query::FindStatus` reads (no result rows
 * are read while the dialog is hidden), and offers Reopen and, while the
 * walk runs, Stop (`find.stop`). A refused Stop is said here, and Stop stays.
 * Nothing renders while the dialog is showing or no search exists.
 */
export function FindBackgroundStatus(props: FindBackgroundStatusProps) {
  const [tick, setTick] = createSignal(0);
  onCleanup(props.controller.subscribe(() => setTick((n) => n + 1)));
  const snap = createMemo(() => {
    tick();
    return props.controller.snapshot();
  });
  const [stopping, setStopping] = createSignal(false);
  /** Core refused the last Stop (the controller records why). */
  const stopError = () => {
    const problem = snap().actionError;
    return problem != null && problem.action === "stop" ? problem.message : null;
  };

  async function stop() {
    setStopping(true);
    try {
      await props.controller.stop();
    } finally {
      setStopping(false);
    }
  }

  return (
    <Show when={!snap().open && snap().session != null}>
      <div class="statusbar__find" role="status" data-testid="find-background">
        <span class="statusbar__find-label">Find: {findFooterLabel(snap())}</span>
        <Show when={stopError()}>
          {(text) => (
            <span class="statusbar__error" data-testid="find-background-error">
              Could not stop the search: {text()}
            </span>
          )}
        </Show>
        <span class="statusbar__find-actions">
          <button type="button" data-testid="find-background-reopen" onClick={() => props.onReopen()}>
            Reopen
          </button>
          <Show when={findViewState(snap()) === "searching"}>
            <button
              type="button"
              data-testid="find-background-stop"
              disabled={stopping()}
              onClick={() => void stop()}
            >
              Stop
            </button>
          </Show>
        </span>
      </div>
    </Show>
  );
}
