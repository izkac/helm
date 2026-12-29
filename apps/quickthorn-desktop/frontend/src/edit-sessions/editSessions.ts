import { query } from "../api";
import { execute } from "../coreCommandGateway";
import type { EditSessionSnapshot, EditSessionState } from "../generated/api";

export { formatMaxBytesMiB, parseMaxBytesInput } from "./editSize";

export async function loadEditSessions(): Promise<EditSessionSnapshot[]> {
  const result = await query("EditSessions");
  if ("EditSessions" in result) return result.EditSessions;
  throw new Error("Unexpected query response for EditSessions.");
}

export async function syncEditSession(id: string, force = false): Promise<void> {
  await execute("edit_session.sync", { id, force });
}

export async function discardEditSession(id: string): Promise<void> {
  await execute("edit_session.discard", { id });
}

export async function closeEditSession(id: string, force = false): Promise<void> {
  await execute("edit_session.close", { id, force });
}

type Tone = "normal" | "attention" | "danger";

export const EDIT_SESSION_STATES: Record<EditSessionState, { label: string; tone: Tone }> = {
  clean: { label: "Clean", tone: "normal" },
  modified_pending_sync: { label: "Modified", tone: "attention" },
  syncing: { label: "Syncing", tone: "normal" },
  conflict: { label: "Conflict", tone: "danger" },
  sync_failed: { label: "Failed", tone: "danger" },
  recovered_dirty: { label: "Recovered", tone: "attention" },
};

const STATE_PRIORITY: readonly EditSessionState[] = [
  "conflict", "sync_failed", "recovered_dirty", "modified_pending_sync", "syncing", "clean",
];

export function summarizeEditSessions(sessions: readonly EditSessionSnapshot[]) {
  const counts = {
    activeCount: sessions.length, dirtyCount: 0, conflictCount: 0, failedOrRecoveredCount: 0,
  };
  const states = new Set<EditSessionState>();
  for (const session of sessions) {
    states.add(session.state);
    if (session.dirty) counts.dirtyCount++;
    if (session.state === "conflict") counts.conflictCount++;
    if (session.state === "sync_failed" || session.state === "recovered_dirty") counts.failedOrRecoveredCount++;
  }
  const primary = STATE_PRIORITY.find(state => states.has(state)) ?? "clean";
  return { ...counts, ...EDIT_SESSION_STATES[primary] };
}

/** Attention remains visible in the status bar without interrupting keyboard work. */
export function nextPromptSession(
  sessions: readonly EditSessionSnapshot[],
  dismissedIds: ReadonlySet<string> = new Set(),
): EditSessionSnapshot | undefined {
  return sessions.find(({ id, state }) => !dismissedIds.has(id) && EDIT_SESSION_STATES[state].tone !== "normal");
}
