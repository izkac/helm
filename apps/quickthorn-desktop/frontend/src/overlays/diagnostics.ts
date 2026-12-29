/**
 * Config-load diagnostics, made visible (task 6.3).
 *
 * The shell reports queue, settings, session, connections, keymap, hotlist, suggestions, and discovery
 * startup failures on its own bridge surface (`bridge.rs`'s
 * `ConfigDiagnostics`). Nothing
 * read it, so a malformed `settings.toml` or `keymap.toml` still opened a
 * window full of working defaults with no explanation anywhere.
 *
 * # Where they surface, and why not only in the Config UI
 *
 * The General section is the obvious home, and it is one of the two — but a
 * reason that appears only once someone opens a settings screen they had no
 * reason to open is nearly as silent as no reason at all. The user whose
 * keymap file is malformed does not know to go looking; what they notice is
 * that a chord does nothing.
 *
 * So these follow the precedent the shell already set for the *one* config
 * failure that was reachable — the queue error, which `main.tsx` reads at
 * mount and renders in the statusbar as `Queue: <reason>`. The same treatment
 * for the other startup facts (`Settings:`, `Session:`, `Connections:`,
 * `Keymap:`, `Favorites:`, `Folder suggestions:`, `Discovery:`) puts the reason in front of the user at
 * startup, and the General section then lists all eight
 * in one place for someone who *is* looking.
 *
 * `statusbarConfigProblems` leaves queue and connections to their dedicated
 * statusbar surfaces. Both remain reachable through the Config UI's full list.
 *
 * Nothing here composes or interprets a reason: the text shown is the shell's
 * own message, verbatim, which is what makes it name the file and the
 * problem. A generic "config failed" would be strictly worse than the
 * silence it replaces.
 */
import { configDiagnostics, type ConfigDiagnostics as ShellConfigDiagnostics } from "../api";

/** Optional for callers holding diagnostics from an older desktop shell. */
type ConfigDiagnostics = ShellConfigDiagnostics & { suggestionsError?: string | null; recentFoldersError?: string | null };

/** Shell-owned startup diagnostics, in the order they are reported. */
export const CONFIG_STORE_IDS = [
  "queue",
  "settings",
  "session",
  "connections",
  "keymap",
  "hotlist",
  "suggestions",
  "recentFolders",
  "discovery",
] as const;

export type ConfigStoreId = (typeof CONFIG_STORE_IDS)[number];

/** One store that failed to load, with the shell's own reason. */
export interface ConfigProblem {
  id: ConfigStoreId;
  /** What to call this store in the UI. */
  label: string;
  /** The shell's reason, verbatim — never composed here. */
  reason: string;
}

/** Label per store. `Record<ConfigStoreId, …>` so a store added to
 *  `ConfigDiagnostics` cannot reach the UI unnamed. */
const LABELS: Record<ConfigStoreId, string> = {
  queue: "Queue",
  settings: "Settings",
  session: "Session",
  connections: "Connections",
  keymap: "Keymap",
  hotlist: "Favorites",
  suggestions: "Folder suggestions",
  recentFolders: "Recent folders",
  discovery: "Discovery",
};

/** Reader per store — the other half of the same exhaustive record, so the
 *  compiler pairs each label with the field it describes. */
const READERS: Record<ConfigStoreId, (d: ConfigDiagnostics) => string | null> = {
  queue: (d) => d.queueError,
  settings: (d) => d.settingsError,
  session: (d) => d.sessionError,
  connections: (d) => d.connectionsError,
  keymap: (d) => d.keymapError,
  hotlist: (d) => d.hotlistError,
  suggestions: (d) => d.suggestionsError ?? null,
  recentFolders: (d) => d.recentFoldersError ?? null,
  discovery: (d) => d.discoveryError,
};

/**
 * Every store that failed, in {@link CONFIG_STORE_IDS} order.
 *
 * Empty on a healthy start (and before the diagnostics have been read at
 * all), so a caller can render nothing rather than an empty "Errors:" box.
 */
export function configProblems(diagnostics: ConfigDiagnostics | null): ConfigProblem[] {
  if (diagnostics === null) return [];
  const problems: ConfigProblem[] = [];
  for (const id of CONFIG_STORE_IDS) {
    const reason = READERS[id](diagnostics);
    if (reason === null || reason === "") continue;
    problems.push({ id, label: LABELS[id], reason });
  }
  return problems;
}

/**
 * The subset shown as permanent statusbar errors. Queue already has its own
 * line, and connections use the dismissible reconnect notice.
 */
export function statusbarConfigProblems(
  diagnostics: ConfigDiagnostics | null,
): ConfigProblem[] {
  return configProblems(diagnostics).filter(
    (problem) => problem.id !== "queue" && problem.id !== "connections",
  );
}

/** Read the shell's diagnostics — `main.tsx` (statusbar) and
 *  `GeneralSection.tsx` (full list) are the runtime callers. */
export function loadConfigDiagnostics(): Promise<ConfigDiagnostics> {
  return configDiagnostics();
}

export type { ConfigDiagnostics };
