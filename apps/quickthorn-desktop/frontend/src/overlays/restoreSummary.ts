/**
 * The one dismissible startup count summary (workspace-network-recovery,
 * task 5.2), fed by `Query::RestoreSnapshot`.
 *
 * Restore no longer blocks startup: local tabs come up immediately and
 * opted-in remote reconnects settle afterwards, so this report is POLLED
 * after startup and re-read on `Event::RecoveryChanged`. The text here is a
 * count summary only — per-record reasons stay with their records in Saved
 * connections (`connections.ts`'s `startupFailureMap`), and the shell's own
 * config-file diagnostics stay in `diagnostics.ts`/General. Dismissing the
 * summary hides the counts for this launch; it erases none of those.
 *
 * A reconnect failure whose saved record has no stored credential is not a
 * fault — it is the normal state after a fresh install or a cleared
 * keychain (desktop-connections spec: "A missing credential is not an
 * error"), so it is counted and phrased as needing credentials rather than
 * as having failed.
 */
import type { ConnectionInfo, RestoreSnapshotResult } from "../generated/api";

export interface RestoreSummary {
  /** Saved connections that reconnected successfully. */
  connected: number;
  /** Failures whose record has no stored credential — invitations, not faults. */
  needsCredentials: number;
  /** Reconnect failures with any other cause. */
  failed: number;
  /** Saved remote tabs that could not restore. */
  tabFailures: number;
  /** Attempts still in flight when this snapshot was taken. */
  pending: number;
}

/** Classify the report against the saved records (the credential hint lives there). */
export function summarizeRestore(
  result: RestoreSnapshotResult,
  connections: readonly ConnectionInfo[],
): RestoreSummary {
  const byNickname = new Map(connections.map((entry) => [entry.nickname, entry]));
  let needsCredentials = 0;
  let failed = 0;
  for (const failure of result.reconnect_failures) {
    const record = byNickname.get(failure.nickname);
    if (record != null && record.kind !== "smb" && !record.credential_present) {
      needsCredentials += 1;
    } else {
      failed += 1;
    }
  }
  return {
    connected: result.connected.length,
    needsCredentials,
    failed,
    tabFailures: result.tab_failures.length,
    pending: result.pending,
  };
}

function plural(count: number, singular: string, pluralForm: string): string {
  return count === 1 ? singular : pluralForm;
}

/**
 * The one-line count summary, or null when nothing needs saying — a clean
 * startup (or one whose attempts are all still pending) renders no notice.
 */
export function restoreSummaryText(summary: RestoreSummary): string | null {
  const issues = summary.needsCredentials + summary.failed + summary.tabFailures;
  if (issues === 0) return null;
  const parts: string[] = [];
  if (summary.connected > 0) {
    parts.push(`${summary.connected} reconnected`);
  }
  if (summary.needsCredentials > 0) {
    parts.push(
      `${summary.needsCredentials} ${plural(summary.needsCredentials, "connection needs", "connections need")} credentials`,
    );
  }
  if (summary.failed > 0) {
    parts.push(
      `${summary.failed} ${plural(summary.failed, "connection", "connections")} could not reconnect`,
    );
  }
  if (summary.tabFailures > 0) {
    parts.push(
      `${summary.tabFailures} remote ${plural(summary.tabFailures, "tab", "tabs")} could not be restored`,
    );
  }
  return parts.join(" · ");
}
