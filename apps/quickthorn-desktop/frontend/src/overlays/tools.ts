/**
 * Pure logic for the Tools section of the Config UI (task 6.1): the external
 * editor command, per-extension editor rules, editor auto-detection/validation,
 * the external terminal, the command dock shell, and the viewer's settings.
 *
 * These go through `./setting-controls.ts` — the dispatch → re-query write
 * path and the two control state machines every settings control in this
 * shell shares. See that file's header for the rule they exist to enforce:
 * the value shown is always the value the store actually holds.
 */
import { query } from "../api";
import { DEFAULT_REMOTE_EDIT_MAX_BYTES, formatMaxBytesMiB, parseMaxBytesInput } from "../edit-sessions/editSize";
import type {
  DetectedEditorSnapshot,
  EditorDiagnosticsSnapshot,
  EditorRuleSnapshot,
  RemoteEditSyncMode,
  SettingsSnapshot,
  ViewerDefaultMode,
} from "../generated/api";
import {
  SettingChoiceController,
  SettingTextController,
  SettingToggleController,
  loadSettingsSnapshot,
  updateSettings,
  type SettingChoiceCallbacks,
  type SettingChoiceOption,
  type SettingTextCallbacks,
  type SettingToggleCallbacks,
} from "./setting-controls";

/**
 * Display label per viewer mode.
 *
 * Typed `Record<ViewerDefaultMode, …>` so the compiler — not a reviewer —
 * catches a mode added to the wire enum without a label here, the same
 * derive-don't-retype rule `THEME_OPTIONS` follows against `EXPLICIT_THEMES`.
 * `ViewerDefaultMode` is already the settings file's own lowercase spelling
 * (`auto | text | hex`) in both directions, so no wire translation is needed
 * — unlike `panel.sort_key`, see `./general.ts`.
 */
const VIEWER_MODE_LABELS: Record<ViewerDefaultMode, string> = {
  auto: "Auto",
  text: "Text",
  hex: "Hex",
};

/** The viewer-mode picker's rows, derived from the label record above. */
export const VIEWER_MODE_OPTIONS: readonly SettingChoiceOption<ViewerDefaultMode>[] = (
  Object.keys(VIEWER_MODE_LABELS) as ViewerDefaultMode[]
).map((id) => ({ id, label: VIEWER_MODE_LABELS[id] }));

export const REMOTE_EDIT_SYNC_MODE_OPTIONS: readonly SettingChoiceOption<RemoteEditSyncMode>[] = [
  { id: "prompt", label: "Ask before uploading" },
  { id: "auto", label: "Upload automatically when unchanged" },
];

/** The Tools section's settings, as the store holds them. */
export interface ToolsSettings {
  editor: string;
  terminal: string;
  shell: string;
  editorRules: EditorRuleSnapshot[];
  openCreatedFileInEditor: boolean;
  remoteEditSyncMode: RemoteEditSyncMode;
  remoteEditMaxBytes: number;
  viewerMode: ViewerDefaultMode;
  wrapF3: boolean;
  wrapQuickView: boolean;
}

/** Project the Tools fields out of a settings snapshot. */
export function toolsSettingsFrom(snapshot: SettingsSnapshot): ToolsSettings {
  return {
    editor: snapshot.tools.editor,
    terminal: snapshot.tools.terminal ?? "",
    shell: snapshot.tools.shell ?? "",
    editorRules: snapshot.tools.editor_rules ?? [],
    openCreatedFileInEditor: snapshot.tools.open_created_file_in_editor ?? false,
    remoteEditSyncMode: snapshot.tools.remote_edit_sync_mode ?? "prompt",
    remoteEditMaxBytes: snapshot.tools.remote_edit_max_bytes ?? DEFAULT_REMOTE_EDIT_MAX_BYTES,
    viewerMode: snapshot.viewer.default_mode,
    wrapF3: snapshot.viewer.wrap_f3,
    wrapQuickView: snapshot.viewer.wrap_quick_view,
  };
}

/** Read Tools settings fresh from core — what `ToolsSection` mounts on,
 *  so a value changed by the CLI or a hand-edited `settings.toml` shows up. */
export async function loadToolsSettings(): Promise<ToolsSettings> {
  return toolsSettingsFrom(await loadSettingsSnapshot());
}

/** Query installed editors and validate an optional draft command via core. */
export async function loadEditorDiagnostics(command?: string): Promise<EditorDiagnosticsSnapshot> {
  const result = await query({
    EditorDiagnostics: command === undefined ? {} : { command },
  });
  if (typeof result === "object" && result !== null && "EditorDiagnostics" in result) {
    return result.EditorDiagnostics;
  }
  throw new Error("unexpected query response for EditorDiagnostics");
}

/** Parse a comma- or whitespace-separated list of file extensions into
 *  normalized lowercase tokens without leading dots (e.g. `*.rs, .MD` -> `["rs", "md"]`). */
export function parseExtensionsInput(raw: string): string[] {
  const out: string[] = [];
  for (const part of raw.split(/[\s,;]+/)) {
    const clean = part
      .trim()
      .replace(/^\*\./, "")
      .replace(/^\.+/, "")
      .toLowerCase();
    if (clean.length > 0 && !out.includes(clean)) {
      out.push(clean);
    }
  }
  return out;
}

/** Format normalized extensions for display in the rule list. */
export function formatExtensionsList(extensions: readonly string[]): string {
  return extensions.map((ext) => `.${ext}`).join(", ");
}

/** Check whether a stored/draft command corresponds to a detected editor chip. */
export function matchesDetectedEditor(
  command: string,
  detected: Pick<DetectedEditorSnapshot, "command" | "program">,
): boolean {
  const normalized = command.trim().toLowerCase();
  if (normalized.length === 0) return false;
  return (
    normalized === detected.command.trim().toLowerCase() ||
    normalized === detected.program.trim().toLowerCase()
  );
}

/**
 * The editor field's status line (task 02-7): pure so the "is this saved"
 * copy is unit tested once rather than assembled inline in the `.tsx`. The
 * draft/stored comparison is the same truth `ToolsSection.tsx`'s Save button
 * `disabled` check uses — a value the store has not confirmed is never
 * described as saved.
 */
export function editorStatus(draft: string, stored: string): string {
  if (draft !== stored) {
    return "Unsaved — press Enter or Save editor to keep it.";
  }
  return stored === ""
    ? "Saved: automatic (VISUAL, EDITOR, then the platform default)"
    : `Saved: ${stored}`;
}

/** Persist `tools.editor` and answer what the store holds afterwards. The
 *  empty string is a real value (VISUAL, EDITOR, then platform default), not
 *  a no-op. */
export async function writeEditor(editor: string): Promise<string> {
  const snapshot = await updateSettings({ editor });
  return snapshot.tools.editor;
}

/** Persist `tools.editor_rules` and answer the normalized rules the store holds. */
export async function writeEditorRules(rules: EditorRuleSnapshot[]): Promise<EditorRuleSnapshot[]> {
  const snapshot = await updateSettings({ editor_rules: rules });
  return snapshot.tools.editor_rules ?? [];
}

/** Persist `tools.open_created_file_in_editor` and answer what the store holds afterwards. */
export async function writeOpenCreatedFileInEditor(value: boolean): Promise<boolean> {
  const snapshot = await updateSettings({ open_created_file_in_editor: value });
  return snapshot.tools.open_created_file_in_editor ?? false;
}

export async function writeRemoteEditSyncMode(mode: RemoteEditSyncMode): Promise<RemoteEditSyncMode> {
  const { tools } = await updateSettings({ remote_edit_sync_mode: mode });
  return tools.remote_edit_sync_mode ?? "prompt";
}

export async function writeRemoteEditMaxBytes(bytes: number): Promise<number> {
  const { tools } = await updateSettings({ remote_edit_max_bytes: bytes });
  return tools.remote_edit_max_bytes ?? DEFAULT_REMOTE_EDIT_MAX_BYTES;
}

export function createRemoteEditSyncModeController(
  callbacks: SettingChoiceCallbacks<RemoteEditSyncMode>,
): SettingChoiceController<RemoteEditSyncMode> {
  return new SettingChoiceController(REMOTE_EDIT_SYNC_MODE_OPTIONS, writeRemoteEditSyncMode, callbacks);
}

export function createRemoteEditMaxBytesController(callbacks: SettingTextCallbacks): SettingTextController {
  return new SettingTextController(
    async input => formatMaxBytesMiB(await writeRemoteEditMaxBytes(parseMaxBytesInput(input))),
    { ...callbacks, keepDraftOnError: true },
  );
}

/** Persist `viewer.default_mode` and answer what the store holds afterwards. */
export async function writeViewerMode(mode: ViewerDefaultMode): Promise<ViewerDefaultMode> {
  const snapshot = await updateSettings({ default_mode: mode });
  return snapshot.viewer.default_mode;
}

/** Persist F3 line wrapping and answer what the store holds afterwards. */
export async function writeF3Wrap(value: boolean): Promise<boolean> {
  const snapshot = await updateSettings({ wrap_f3: value });
  return snapshot.viewer.wrap_f3;
}

/** Persist quick-view line wrapping and answer what the store holds afterwards. */
export async function writeQuickViewWrap(value: boolean): Promise<boolean> {
  const snapshot = await updateSettings({ wrap_quick_view: value });
  return snapshot.viewer.wrap_quick_view;
}

/** The editor field's controller — `ToolsSection.tsx`'s runtime caller. */
export function createEditorController(callbacks: SettingTextCallbacks): SettingTextController {
  return new SettingTextController(writeEditor, callbacks);
}

/** The Open-created-file-in-editor checkbox's shared ordered-write controller. */
export function createOpenCreatedFileInEditorController(
  callbacks: SettingToggleCallbacks,
): SettingToggleController {
  return new SettingToggleController(writeOpenCreatedFileInEditor, callbacks);
}

/** The viewer-mode list's controller — `ToolsSection.tsx`'s runtime caller. */
export function createViewerModeController(
  callbacks: SettingChoiceCallbacks<ViewerDefaultMode>,
): SettingChoiceController<ViewerDefaultMode> {
  return new SettingChoiceController(VIEWER_MODE_OPTIONS, writeViewerMode, callbacks);
}

/** The F3 Wrap checkbox's shared ordered-write controller. */
export function createF3WrapController(callbacks: SettingToggleCallbacks): SettingToggleController {
  return new SettingToggleController(writeF3Wrap, callbacks);
}

/** The Quick View Wrap checkbox's shared ordered-write controller. */
export function createQuickViewWrapController(
  callbacks: SettingToggleCallbacks,
): SettingToggleController {
  return new SettingToggleController(writeQuickViewWrap, callbacks);
}
