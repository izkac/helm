/**
 * Shared post-execute overlay routing for chord resolve and palette confirm.
 *
 * UI entry-point no-ops (`palette.open`, `nav.history_list`,
 * `panel.drive_menu`, `ui.settings_open`), name-needed `hotlist.go`,
 * `view.open` (F3 — core already armed the session), `find.start` (Alt+F7),
 * `file.multi_rename.preview` (Ctrl+M), and the file-tool entry points
 * `file.properties` / `file.open_with` all open shell chrome after the
 * command id is known — the shell must not special-case only the key path.
 */

import { requiresHotlistPicker } from "./hotlist";

export function isComparisonControl(id: string): boolean {
  return id === "sync.apply" || id === "sync.preview" || id === "sync.set_action" ||
    id === "sync.cancel" || id === "compare.cancel";
}

export type ShellOverlayTarget =
  | "palette"
  | "history"
  | "hotlist"
  | "favorites-quick-menu"
  | "locations"
  | "settings"
  | "managed-folders"
  | "developer-storage"
  | "managed-tools"
  | "help"
  | "viewer"
  | "diff"
  | "sync"
  | "find"
  | "multi-rename"
  | "connections"
  | "file-properties"
  | "open-with"
  | "system-menu"
  | "git-history"
  | "git-revision"
  | "git-worktree";

/** Which overlay the shell should open for this command id, if any. */
export function shellOverlayForCommand(id: string): ShellOverlayTarget | null {
  if (id === "palette.open") return "palette";
  if (id === "nav.history_list") return "history";
  if (id === "hotlist.quick_menu") return "favorites-quick-menu";
  if (requiresHotlistPicker(id)) return "hotlist";
  if (id === "hotlist.manage_open") return "hotlist";
  if (id === "hotlist.project_add_favorite") return "hotlist";
  if (id === "panel.drive_menu") return "locations";
  if (id === "ui.settings_open") return "settings";
  if (id === "managed.view") return "managed-folders";
  if (id === "managed.storage") return "developer-storage";
  if (id === "managed.tools") return "managed-tools";
  if (id === "ui.help_open") return "help";
  if (id === "view.open") return "viewer";
  if (id === "compare.files") return "diff";
  if (id === "sync.start") return "sync";
  if (id === "find.start") return "find";
  if (id === "file.multi_rename.preview") return "multi-rename";
  if (id === "connections.manager_open") return "connections";
  if (id === "file.properties") return "file-properties";
  if (id === "file.open_with") return "open-with";
  if (id === "file.system_menu") return "system-menu";
  if (id === "git.file_history") return "git-history";
  if (id === "git.open_revision") return "git-revision";
  if (id === "git.open_worktree") return "git-worktree";
  return null;
}

/**
 * An argless `find.start` invocation (Alt+F7, palette, fn-bar) must open the
 * panel WITHOUT dispatching to core: dispatching starts a match-all walk of
 * the pane directory that nobody asked for (spec: the chord opens the panel;
 * submitting the FORM dispatches `find.start` with the typed criteria). A
 * binding that carries real args still executes as written.
 */
export function opensFindPanelWithoutExecute(
  id: string,
  args?: Record<string, unknown>,
): boolean {
  return id === "find.start" && (args == null || Object.keys(args).length === 0);
}

/** Desktop presentation captures once; the headless command is a real core query. */
export function opensQuickMenuWithoutExecute(id: string, args: unknown = null): boolean {
  return id === "hotlist.quick_menu" && args === null;
}

/** Palette and chrome have no place identity. The Project picker collects it. */
export function opensProjectPickerWithoutExecute(id: string): boolean {
  return id === "hotlist.project_add_favorite";
}

/** An argless `git.open_revision` opens the revision picker instead of failing on empty rev. */
export function opensGitRevisionPickerWithoutExecute(id: string, args: unknown = null): boolean {
  if (id !== "git.open_revision") return false;
  if (args == null || typeof args !== "object") return true;
  const rev = (args as { rev?: unknown }).rev;
  return typeof rev !== "string" || rev.trim().length === 0;
}

/** An argless `git.open_worktree` opens the worktree picker instead of failing on empty path. */
export function opensGitWorktreePickerWithoutExecute(id: string, args: unknown = null): boolean {
  if (id !== "git.open_worktree") return false;
  if (args == null || typeof args !== "object") return true;
  const path = (args as { path?: unknown }).path;
  return typeof path !== "string" || path.trim().length === 0;
}

/** Saved-favorite commands open Favorites. Add from the palette opens Project. */
export function hotlistPickerSource(id: string): "favorites" | "project" {
  return id === "hotlist.project_add_favorite" ? "project" : "favorites";
}

/** Apply the shared post-execute route; entry surfaces never open overlays directly. */
export function routeExecutedShellOverlay(
  id: string,
  open: (target: ShellOverlayTarget) => void,
): ShellOverlayTarget | null {
  const target = shellOverlayForCommand(id);
  if (target !== null) open(target);
  return target;
}

/**
 * Palette confirm may Execute most commands, but `hotlist.go` needs a name —
 * open the picker instead (same as the chord `needsHotlist` path).
 */
export function shouldExecuteFromPalette(id: string): boolean {
  return !requiresHotlistPicker(id)
    && !opensProjectPickerWithoutExecute(id)
    && !opensGitRevisionPickerWithoutExecute(id)
    && !opensGitWorktreePickerWithoutExecute(id);
}
