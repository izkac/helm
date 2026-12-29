/**
 * Exact-mount Disconnect (task 5.6).
 *
 * Core is the authority on whether a mount may be detached. It refuses a mount
 * an active job is using — naming the operation and the tabs it would disturb —
 * and an OS mount it cannot disconnect, naming the platform's own reason. These
 * helpers keep that refusal typed so the manager can leave the row exactly as
 * core reported it, link to the existing queue, and never force an unmount or
 * cancel a job to make a disconnect succeed.
 */
import { CoreError } from "../coreError";

/**
 * A refused Disconnect, in one shape for every cause. `jobId`/`affectedTabs`
 * are set only when the workspace named them, so the surface never invents an
 * operation to link to.
 */
export interface MountDisconnectRefusal {
  kind: "busy" | "unsupported" | "failed";
  /** The refusal in the workspace's own words; shown as-is. */
  reason: string;
  /** The operation still using the mount, when the workspace named one. */
  jobId: number | null;
  /** The tabs the workspace said would be disturbed, when it said so. */
  affectedTabs: string | null;
}

/**
 * The workspace's own busy refusal. `quickthorn-core` composes
 * `Job {n} uses this share; … before disconnecting ({tabs} would be disturbed)`.
 * The parser also tolerates the superseded "Job job {n} …" spelling (the old
 * `JobId` `Display`), so a frontend built against either core still links to
 * that exact queue item instead of guessing which of several running jobs holds
 * the mount.
 */
const BUSY_JOB = /Job (?:job )?(\d+) uses this share/;
// The tab phrase itself carries parentheses ("right pane tab(s)"), so match the
// last ` would be disturbed)` rather than stopping at the first `)`.
const BUSY_TABS = /before disconnecting \((.*) would be disturbed\)/;

/** The workspace's busy refusal, or null when this is a different failure. */
export function busyDisconnectRefusal(error: unknown): MountDisconnectRefusal | null {
  const reason = errorReason(error);
  if (reason == null) return null;
  const job = BUSY_JOB.exec(reason);
  if (job == null) return null;
  const tabs = BUSY_TABS.exec(reason);
  return {
    kind: "busy",
    reason,
    jobId: Number(job[1]),
    affectedTabs: tabs == null ? null : tabs[1]!,
  };
}

/**
 * Classify any disconnect refusal. A non-busy refusal keeps the workspace's own
 * words — an OS-owned mount's platform reason is one of these — and null means
 * nothing usable was reported, so the caller should fall back to its own error.
 */
export function mountDisconnectRefusal(
  error: unknown,
): MountDisconnectRefusal | null {
  const busy = busyDisconnectRefusal(error);
  if (busy != null) return busy;
  const reason = errorReason(error);
  if (reason == null) return null;
  return { kind: "failed", reason, jobId: null, affectedTabs: null };
}

function errorReason(error: unknown): string | null {
  if (error instanceof CoreError) return error.api.reason;
  if (error instanceof Error) return error.message;
  if (error == null) return null;
  return String(error);
}

/**
 * The affected-tabs line for the surface, or null when there is nothing extra
 * to say: the workspace's own refusal already names "no open tab" when no pane
 * would be disturbed, so repeating it as "Also open in …" would be noise.
 */
export function affectedTabsCopy(refusal: MountDisconnectRefusal): string | null {
  const tabs = refusal.affectedTabs;
  if (tabs == null || tabs === "no open tab") return null;
  return `Also open in ${tabs}.`;
}
