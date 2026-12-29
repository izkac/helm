/**
 * Pure multi-rename dialog controller — rule state → preview dispatch →
 * `Query::MultiRenamePreview` re-query, global undo gating, Jobs progress.
 * No DOM; overlay chrome is MultiRenameOverlay.tsx (task 5.2).
 */
import type {
  Command,
  JobInfo,
  MultiRenamePreset,
  MultiRenamePreviewResult,
  MultiRenamePreviewRow,
  MultiRenamePreviewStatus,
  MultiRenameRulesSnapshot,
  Query,
  QueryResult,
  UndoInfo,
} from "../generated/api";

export type MultiRenameCase = MultiRenameRulesSnapshot["case"];
export type MultiRenameRulesState = MultiRenameRulesSnapshot;

export interface MultiRenameSnapshot {
  rules: MultiRenameRulesState;
  rows: MultiRenamePreviewRow[];
  applyJobId: number | null;
  applyJobCompleted: boolean;
  jobs: JobInfo[];
  loading: boolean;
  error: string | null;
  presets: MultiRenamePreset[];
  presetError: string | null;
  metadataPending: boolean;
  editorReady: boolean;
  editorImportFailed: boolean;
  explicitNames: string[] | null;
  editedRows: ReadonlyMap<number, string>;
  open: boolean;
}

export type MultiRenameQueryFn = (q: Query) => Promise<QueryResult>;
export type MultiRenameDispatchFn = (command: Command) => Promise<QueryResult | null>;

export interface MultiRenameController {
  snapshot: () => MultiRenameSnapshot;
  setRules: (partial: Partial<MultiRenameRulesState>) => void;
  setOpen: (open: boolean) => void;
  /** Dispatch preview with current rules, then re-query MultiRenamePreview. */
  preview: () => Promise<void>;
  /** Re-query MultiRenamePreview (+ Jobs) without re-dispatching preview. */
  refresh: () => Promise<void>;
  pollMetadata: () => Promise<void>;
  refreshPresets: () => Promise<void>;
  loadPreset: (name: string) => Promise<void>;
  savePreset: (name: string) => Promise<void>;
  deletePreset: (name: string) => Promise<void>;
  editRow: (index: number, name: string) => Promise<void>;
  clearEdits: () => Promise<void>;
  editNames: () => Promise<void>;
  reloadNames: () => Promise<void>;
  close: () => Promise<void>;
  apply: () => Promise<void>;
  undo: () => Promise<void>;
  /** Current workspace-global undo status from the shared queue store. */
  undoInfo: () => UndoInfo | undefined;
  /** Re-query Jobs only (progress strip / footer). */
  refreshJobs: () => Promise<void>;
}

/** Defaults match core `MultiRenameArgs::default`. */
export function defaultMultiRenameRules(): MultiRenameRulesState {
  return {
    mask: "",
    search: "",
    replace: "",
    regex: false,
    counter_start: 1,
    counter_step: 1,
    counter_width: 1,
    case: "none",
  };
}

/** Rename-mask tokens the dialog offers as insert pills (core expands them). */
export const MULTI_RENAME_MASK_TOKENS = [
  { token: "[P]", label: "Folder" },
  { token: "[YMD]", label: "Date" },
  { token: "[C]", label: "Counter" },
  { token: "[N]", label: "Name" },
  { token: "[E]", label: "Ext" },
] as const;

export const MULTI_RENAME_EXTRA_TOKENS = [
  { token: "[N1-5]", label: "First five name characters" },
  { token: "[N3-]", label: "Name from character three" },
  { token: "[N-4]", label: "Last four name characters" },
  { token: "[E1-2]", label: "First two extension characters" },
  { token: "[P1-5]", label: "First five parent characters" },
  { token: "[hms]", label: "Modified time (HHMMSS)" },
  { token: "[Y]", label: "Modified year" },
  { token: "[M]", label: "Modified month" },
  { token: "[D]", label: "Modified day" },
  { token: "[h]", label: "Modified hour" },
  { token: "[m]", label: "Modified minute" },
  { token: "[s]", label: "Modified second" },
  { token: "[exif.date]", label: "Image date (YYYY-MM-DD)" },
  { token: "[exif.ymd]", label: "Image date (YYYYMMDD)" },
  { token: "[exif.width]", label: "Image width" },
  { token: "[exif.height]", label: "Image height" },
  { token: "[exif.camera]", label: "Camera model" },
] as const;

/**
 * Insert `token` into `value` over the selection `[start, end)` (the caret
 * when equal); answers the new value and the caret after the token.
 */
export function insertMaskToken(
  value: string,
  token: string,
  start: number | null,
  end: number | null,
): { value: string; caret: number } {
  const from = Math.min(Math.max(start ?? value.length, 0), value.length);
  const to = Math.min(Math.max(end ?? from, from), value.length);
  return { value: value.slice(0, from) + token + value.slice(to), caret: from + token.length };
}

/** True when Apply is a courtesy-allowed action (core still enforces). */
export function canApply(rows: readonly MultiRenamePreviewRow[]): boolean {
  return applyDisabledReason(rows) === null;
}

/** Honest disabled copy for Apply; null when enabled. */
export function applyDisabledReason(
  rows: readonly MultiRenamePreviewRow[],
): string | null {
  if (rows.length === 0) {
    return "No preview rows — adjust the rules or selection";
  }
  if (rows.some((r) => r.status === "collision")) {
    return "Apply unavailable — preview has collisions";
  }
  if (rows.some((r) => r.status === "invalid")) {
    return "Apply unavailable — preview has invalid destinations";
  }
  if (!rows.some((row) => row.status === "ok")) return "No names would change";
  return null;
}

export function previewApplyDisabledReason(state: MultiRenameSnapshot): string | null {
  if (state.loading) return "Updating preview…";
  if (state.metadataPending) return "Waiting for image metadata…";
  if (state.editorImportFailed) return "Reload corrected names or clear edited names";
  return applyDisabledReason(state.rows);
}

export function canUndo(
  undo: UndoInfo | undefined,
  applyJobId: number | null,
  applyJobCompleted: boolean,
): boolean {
  return (
    applyJobCompleted &&
    applyJobId != null &&
    undo?.state === "Ready" &&
    undo.source_job_id === applyJobId
  );
}

/** Honest disabled copy for Undo; null when enabled. */
export function undoDisabledReason(
  undo: UndoInfo | undefined,
  applyJobId: number | null,
  applyJobCompleted: boolean,
): string | null {
  if (applyJobId == null) {
    return "Apply a rename first";
  }
  if (!applyJobCompleted) {
    return "Undo available when the apply job completes";
  }
  if (undo == null) {
    return "Checking global undo availability…";
  }
  if (undo.source_job_id != null && undo.source_job_id !== applyJobId) {
    return "A newer file action replaced this multi-rename undo";
  }
  if (undo.state === "Ready" && undo.source_job_id === applyJobId) {
    return null;
  }
  if (undo.disabled_reason) {
    return undo.disabled_reason;
  }
  if (undo.state === "Busy") {
    return "Undo available when current file work finishes";
  }
  if (undo.state === "Unavailable") {
    return "This multi-rename cannot be undone safely";
  }
  return "This multi-rename undo has already been used";
}

/** Token-backed status class for a preview row (distinct per status). */
export function rowStatusClass(status: MultiRenamePreviewStatus): string {
  return `multi-rename-row multi-rename-row--${status}`;
}

/**
 * Footer label for the latest multi-rename job among `jobs`, or null when
 * none. Copy/other verbs must not masquerade as multi-rename progress.
 */
export function multiRenameJobLabel(jobs: readonly JobInfo[]): string | null {
  const mine = [...jobs].reverse().find((j) => j.verb === "multi-rename");
  if (mine == null) return null;
  const { items_done, items_total } = mine.progress;
  const progress =
    items_total > 0 ? ` · ${items_done}/${items_total} items` : "";
  return `multi-rename · ${mine.state}${progress}`;
}

function emptySnapshot(
  rules: MultiRenameRulesState = defaultMultiRenameRules(),
): MultiRenameSnapshot {
  return {
    rules: { ...rules },
    rows: [],
    applyJobId: null,
    applyJobCompleted: false,
    jobs: [],
    loading: false,
    error: null,
    presets: [],
    presetError: null,
    metadataPending: false,
    editorReady: false,
    editorImportFailed: false,
    explicitNames: null,
    editedRows: new Map(),
    open: false,
  };
}

function errorMessage(err: unknown): string {
  if (err instanceof Error) return err.message;
  return String(err);
}

function previewFields(preview: MultiRenamePreviewResult, current: MultiRenamePreviewRow[]) {
  return {
    rows: preview.rows.map((row, index) => {
      const previous = current[index];
      return previous?.source === row.source
        && previous.destination === row.destination
        && previous.status === row.status
        && previous.note === row.note
        ? previous
        : row;
    }),
    applyJobId: preview.apply_job_id ?? null,
    applyJobCompleted: preview.apply_job_completed,
    metadataPending: preview.metadata_pending ?? false,
    editorReady: preview.editor_ready ?? false,
    editorImportFailed: preview.editor_import_failed ?? false,
    explicitNames: preview.explicit_names ?? null,
  };
}

/**
 * Stateful multi-rename machine over injected query/dispatch (no live Tauri).
 */
export function createMultiRenameController(deps: {
  query: MultiRenameQueryFn;
  dispatch: MultiRenameDispatchFn;
  undo: () => UndoInfo | undefined;
  refreshUndo: () => Promise<UndoInfo>;
}): MultiRenameController {
  let state = emptySnapshot();
  let generation = 0;
  let editSources: string[] = [];

  function forgetEdits() {
    editSources = [];
    state = { ...state, editedRows: new Map() };
  }
  let pending = Promise.resolve();

  // Keep the command and its observation together. A delayed response must
  // never install rows for an earlier draft or overtake a later core command.
  function serialize(operation: () => Promise<void>): Promise<void> {
    const result = pending.then(operation);
    pending = result.catch(() => undefined);
    return result;
  }

  async function readPreview(version: number) {
    const result = await deps.query("MultiRenamePreview");
    if (version !== generation) return;
    if (!("MultiRenamePreview" in result)) {
      throw new Error("Could not read the multi-rename preview");
    }
    return result.MultiRenamePreview;
  }

  async function fetchPreview(version: number, mergeEdits = false) {
    let preview = await readPreview(version);
    if (!preview || version !== generation) return;
    if (mergeEdits && state.editedRows.size && !preview.metadata_pending) {
      // Only core expands rules. Revalidate the full, ordered set after
      // substituting exceptions, including siblings hidden by a UI filter.
      const names = editedNames(preview.rows);
      await execute("file.multi_rename.preview", { ...state.rules, explicit_names: names });
      if (version !== generation) return;
      preview = await readPreview(version);
      if (!preview || version !== generation) return;
    }
    if (state.editedRows.size && !preview.metadata_pending && !preview.editor_ready) {
      verifyEditedPreview(preview);
    }
    state = { ...state, ...previewFields(preview, state.rows) };
  }

  function verifyEditedPreview(preview: MultiRenamePreviewResult) {
    const explicit = preview.explicit_names;
    const names = editedNames(preview.rows);
    if (!explicit || explicit.length !== names.length ||
        names.some((name, i) => name !== explicit[i] || name !== preview.rows[i]?.destination)) {
      throw new Error("The edited preview changed. Clear the edits and try again.");
    }
  }

  function editedNames(rows: MultiRenamePreviewRow[]) {
    if (rows.length !== editSources.length || rows.some((row, i) => row.source !== editSources[i])) {
      throw new Error("The selection changed. Clear the edits and try again.");
    }
    return rows.map((row, i) => state.editedRows.get(i) ?? row.destination);
  }

  function editRow(index: number, name: string) {
    if (state.loading || state.metadataPending || state.editorReady || !state.rows[index]) return Promise.resolve();
    if (!state.editedRows.size) editSources = state.rows.map(row => row.source);
    state = { ...state, editedRows: new Map(state.editedRows).set(index, name) };
    return updatePreview({
      id: "file.multi_rename.preview",
      args: { ...state.rules, explicit_names: editedNames(state.rows) },
    });
  }

  function execute(id: string, args?: Record<string, unknown>) {
    return deps.dispatch({ Execute: args === undefined ? { id } : { id, args } });
  }

  function updatePreview(
    command?: { id: string; args?: Record<string, unknown> },
    retainOnFailure = false,
  ): Promise<void> {
    const version = ++generation;
    state = { ...state, open: true, loading: true, error: null };
    return serialize(async () => {
      if (version !== generation) return;
      try {
        if (command) await execute(command.id, command.args);
        if (version === generation) {
          await fetchPreview(version, command?.id === "file.multi_rename.preview" && !command.args?.explicit_names);
        }
      } catch (err) {
        if (version !== generation) return;
        if (retainOnFailure) {
          await fetchPreview(version).catch(() => undefined);
          if (version !== generation) return;
        }
        state = {
          ...state,
          ...(retainOnFailure ? {} : {
            rows: [], metadataPending: false, editorReady: false, explicitNames: null,
          }),
          editorImportFailed: state.editorImportFailed ||
            command?.id === "file.multi_rename.edit_names_import",
          error: errorMessage(err),
        };
        if (command?.id === "file.multi_rename.apply" || command?.id === "file.undo") throw err;
      } finally {
        if (version === generation) state = { ...state, loading: false };
      }
    });
  }

  async function pollMetadata(): Promise<void> {
    const version = generation;
    if (!state.open || state.loading || !state.metadataPending) return;
    try {
      await serialize(async () => {
        if (version === generation && state.metadataPending) await fetchPreview(version, true);
      });
    } catch (err) {
      if (version === generation) {
        state = { ...state, rows: [], metadataPending: false, error: errorMessage(err) };
      }
    }
  }

  async function refreshJobs(): Promise<void> {
    const version = generation;
    try {
      const result = await deps.query("Jobs");
      if (!("Jobs" in result)) {
        throw new Error(`expected a Jobs result, got ${Object.keys(result)[0]}`);
      }
      if (version === generation) state = { ...state, jobs: [...result.Jobs] };
    } catch (err) {
      if (version === generation) state = { ...state, error: errorMessage(err) };
    }
  }

  async function refreshPresets(): Promise<void> {
    try {
      const result = await deps.query("MultiRenamePresets");
      if (!("MultiRenamePresets" in result)) throw new Error("Could not read saved presets");
      state = { ...state, presets: result.MultiRenamePresets.presets, presetError: null };
    } catch (err) {
      state = { ...state, presetError: errorMessage(err) };
    }
  }

  function changePresets(id: string, args: Record<string, unknown>): Promise<void> {
    return serialize(async () => {
      try {
        await execute(id, args);
        await refreshPresets();
      } catch (err) {
        state = { ...state, presetError: errorMessage(err) };
      }
    });
  }

  function preview(): Promise<void> {
    return updatePreview({ id: "file.multi_rename.preview", args: { ...state.rules } });
  }

  async function refresh(): Promise<void> {
    await updatePreview();
    await Promise.all([refreshJobs(), deps.refreshUndo()]);
  }

  async function apply(): Promise<void> {
    const reason = previewApplyDisabledReason(state);
    if (reason) throw new Error(reason);
    const args = { ...state.rules, ...(state.explicitNames && { explicit_names: state.explicitNames }) };
    await updatePreview({ id: "file.multi_rename.apply", args }, true);
    await Promise.all([refreshJobs(), deps.refreshUndo()]);
  }

  async function undo(): Promise<void> {
    const undo = deps.undo();
    if (!canUndo(undo, state.applyJobId, state.applyJobCompleted)) {
      throw new Error(
        undoDisabledReason(undo, state.applyJobId, state.applyJobCompleted) ??
          "Undo unavailable",
      );
    }
    await updatePreview({ id: "file.undo" }, true);
    await Promise.all([refreshJobs(), deps.refreshUndo()]);
  }

  return {
    snapshot: () => ({
      ...state,
      rules: { ...state.rules },
      rows: [...state.rows],
      jobs: [...state.jobs],
    }),
    setRules: (partial) => {
      generation++;
      state = { ...state, rules: { ...state.rules, ...partial }, loading: true };
    },
    setOpen: (open) => {
      if (!open) generation++;
      state = { ...state, open };
    },
    preview,
    refresh,
    pollMetadata,
    refreshPresets,
    loadPreset: async (name) => {
      // Re-read the store first: core's preset_load reads it from disk, so
      // the fields must show those rules, not a list cached earlier.
      await refreshPresets();
      const preset = state.presets.find((candidate) => candidate.name === name);
      if (!preset) {
        state = { ...state, presetError: `Preset ${name} no longer exists` };
        return;
      }
      forgetEdits();
      state = { ...state, rules: { ...preset.rules } };
      await updatePreview({ id: "file.multi_rename.preset_load", args: { name } });
    },
    savePreset: (name) => changePresets("file.multi_rename.preset_save", {
      name, rules: { ...state.rules },
    }),
    deletePreset: (name) => changePresets("file.multi_rename.preset_delete", { name }),
    editRow,
    clearEdits: () => {
      forgetEdits();
      return preview();
    },
    editNames: () => updatePreview({ id: "file.multi_rename.edit_names_begin" }, true),
    reloadNames: async () => {
      await updatePreview({ id: "file.multi_rename.edit_names_import" }, true);
      // A successful import replaces the entire list, including exceptions.
      if (state.editorReady && state.explicitNames && !state.editorImportFailed && !state.error) forgetEdits();
    },
    close: () => {
      generation++;
      state = { ...state, open: false };
      return serialize(async () => { await execute("file.multi_rename.cancel"); });
    },
    apply,
    undo,
    undoInfo: deps.undo,
    refreshJobs,
  };
}

/** Esc / Close — clear the open signal and restore pane focus. */
export async function dismissMultiRename(deps: {
  clearOpen: () => void;
  focusPane: () => void;
}): Promise<void> {
  deps.clearOpen();
  deps.focusPane();
}
