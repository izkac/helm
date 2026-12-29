interface ManagedStartupNoticeProps {
  message: string;
  hasWarning: boolean;
  onOpenManaged: () => void;
  onDismiss: () => void;
}

/**
 * Calm launch-only startup notice built from `last-report.json`.
 * Dismissal hides it for the current launch only.
 */
export function ManagedStartupNotice(props: ManagedStartupNoticeProps) {
  return (
    <div
      class="statusbar__reconnect-notice"
      data-testid="managed-startup-notice"
      data-warning={props.hasWarning ? "true" : "false"}
      role="status"
    >
      <span class="statusbar__reconnect-reason">{props.message}</span>
      <span class="statusbar__reconnect-actions">
        <button type="button" onClick={props.onOpenManaged}>
          Managed folders
        </button>
        <button type="button" onClick={props.onDismiss}>
          Dismiss
        </button>
      </span>
    </div>
  );
}
