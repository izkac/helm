import { createMemo, Show } from "solid-js";
import type { EditSessionSnapshot } from "../generated/api";
import { nextPromptSession, summarizeEditSessions } from "./editSessions";

export function EditSessionStatus(props: {
  sessions: readonly EditSessionSnapshot[];
  onOpen: () => void;
}) {
  const summary = createMemo(() => summarizeEditSessions(props.sessions));
  const needsReview = createMemo(() => nextPromptSession(props.sessions) !== undefined);
  return (
    <Show when={summary().activeCount > 0}>
      <button
        type="button"
        class="shell-overlay__btn edit-session-status"
        data-testid="edit-session-status"
        aria-haspopup="dialog"
        title={needsReview() ? "Review saved edits and conflicts" : "Manage external edit sessions"}
        onClick={props.onOpen}
      >
        {summary().activeCount} edit {summary().activeCount === 1 ? "session" : "sessions"}
        <span class="edit-session-badge" data-tone={summary().tone} aria-live="polite">
          {summary().label}
        </span>
      </button>
    </Show>
  );
}
