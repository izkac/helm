/**
 * Read-only core queries and shell-owned startup/status calls.
 *
 * Product commands deliberately do not live here: every Command/Execute must
 * enter the workspace-wide `CoreCommandGateway`. Keeping this module
 * free of workspace commands makes the exclusion boundary visible to imports
 * and guardable.
 */
import { invoke } from "@tauri-apps/api/core";
import type { Query, QueryResult } from "./generated/api";
export { CoreError } from "./coreError";
import { asCoreError } from "./coreError";

/** Ask core one question. */
export async function query(q: Query): Promise<QueryResult> {
  try {
    return await invoke<QueryResult>("run_query", { query: q });
  } catch (err) {
    throw asCoreError(err);
  }
}

/**
 * Shell queue attach status — not a quickthorn-api query.
 *
 * Queue-location policy lives in the desktop shell. When prepare/attach fails,
 * `queueError` is the actionable message the statusbar must show.
 */
export interface QueueStatus {
  queueDir: string | null;
  queueError: string | null;
  writesAvailable: boolean;
}

export async function queueStatus(): Promise<QueueStatus> {
  return invoke<QueueStatus>("queue_status");
}

/** Populate the shared drive-capacity cache without delaying desktop startup. */
export async function hydratePaneCapacity(): Promise<void> {
  return invoke<void>("hydrate_pane_capacity");
}

/**
 * Refresh cached capacity for already-known local volumes only (never probes
 * network mounts). Resolves `true` when at least one volume's byte counts changed.
 */
export async function refreshPaneCapacity(): Promise<boolean> {
  return invoke<boolean>("refresh_pane_capacity");
}

/**
 * Shell config-load diagnostics — not a quickthorn-api query either.
 *
 * The reason (if any) each shell-owned store failed to
 * load. These are shell facts — which file *this process* resolved and why it
 * failed — so they ride the shell's own bridge surface rather than the core
 * API (`bridge.rs`'s `ConfigDiagnostics`, a sibling of {@link QueueStatus}).
 * Without a reader here a malformed `settings.toml` is completely silent: the
 * window opens on working defaults and never says why.
 */
export interface ConfigDiagnostics {
  queueError: string | null;
  settingsError: string | null;
  sessionError: string | null;
  connectionsError: string | null;
  keymapError: string | null;
  hotlistError: string | null;
  discoveryError: string | null;
  /** Why the saved find searches store could not be attached (shown on the Find dialog's Saved page). */
  savedSearchesError?: string | null;
}

export async function configDiagnostics(): Promise<ConfigDiagnostics> {
  return invoke<ConfigDiagnostics>("config_diagnostics");
}

/** Open the OS native file picker to choose an external editor executable. */
export async function pickEditorExecutable(): Promise<string | null> {
  return invoke<string | null>("pick_editor_executable");
}

/** Open the OS native file picker and return the terminal executable path. */
export async function pickTerminalExecutable(): Promise<string | null> {
  return invoke<string | null>("pick_terminal_executable");
}

/** Open the OS native folder picker and return the chosen local directory path. */
export async function pickFolder(title?: string): Promise<string | null> {
  return invoke<string | null>("pick_folder", title ? { title } : {});
}
