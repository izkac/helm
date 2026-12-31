import { Show } from "solid-js";
import { updateText, type Updates } from "../updates/updates";

/** The status bar's note about a newer version, or how a requested check ended. */
export function UpdateNotice(props: { updates: Updates }) {
  return (
    <Show when={props.updates.view()}>
      {(view) => (
        <div class="statusbar__reconnect-notice" role="status" data-testid="update-notice" data-update={view().kind}>
          <span class="statusbar__reconnect-reason">{updateText(view())}</span>
          <span class="statusbar__reconnect-actions">
            <Show when={view().kind === "available"}>
              <button type="button" data-testid="update-open" title="Opens the release page in your web browser"
                onClick={() => void props.updates.open()}>What's new</button>
              <button type="button" data-testid="update-skip" onClick={() => void props.updates.skip()}>
                Skip this version
              </button>
            </Show>
            <Show when={view().kind !== "checking"}>
              <button type="button" data-testid="update-dismiss" onClick={() => props.updates.dismiss()}>Dismiss</button>
            </Show>
          </span>
        </div>
      )}
    </Show>
  );
}
