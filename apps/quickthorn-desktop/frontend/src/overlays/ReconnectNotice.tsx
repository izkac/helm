interface ReconnectNoticeProps {
  reason: string;
  onOpenConnections: () => void;
  onDismiss: () => void;
}

/**
 * The one launch-only startup recovery notice (workspace-network-recovery,
 * task 5.2): a count summary of what startup reconnected and what needs
 * attention, or the shell's own connection-store load error. Dismissal is
 * session-only and hides just this summary — the per-record reasons stay
 * with their records in Saved connections, and the shell diagnostics stay
 * in Settings → General.
 */
export function ReconnectNotice(props: ReconnectNoticeProps) {
  return (
    <div class="statusbar__reconnect-notice" role="status">
      <span class="statusbar__reconnect-reason">{props.reason}</span>
      <span class="statusbar__reconnect-actions">
        <button type="button" onClick={props.onOpenConnections}>
          Saved connections
        </button>
        <button type="button" onClick={props.onDismiss}>
          Dismiss
        </button>
      </span>
    </div>
  );
}
