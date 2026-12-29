import { query } from "../api";
import { coreCommands, execute } from "../coreCommandGateway";
import { CoreError } from "../coreError";
import type { FavoritesExported, FavoritesExportFormat, FavoritesImportApplied, FavoritesImportCandidate, FavoritesImportPreviewWindow, FavoritesImportSource, FavoritesImportStatus, FavoritesInterchangeError, FolderCompletionWindow, FolderOpenContext } from "../generated/api";
import { captureFolderContext } from "./hotlist";
import { pickerDestination, pickerFileSource } from "./pickerTransfer";

export const IMPORT_SOURCES: readonly { id: FavoritesImportSource; label: string }[] = [
  { id: "total_commander", label: "Total Commander" }, { id: "double_commander", label: "Double Commander" },
  { id: "explorer", label: "Explorer Quick Access" }, { id: "gtk", label: "GTK bookmarks" }, { id: "quickthorn", label: "Quickthorn portable favorites" },
];
export interface FavoritesInterchangeState {
  mode: "import" | "export"; source: FavoritesImportSource; sources: typeof IMPORT_SOURCES;
  path: string; encoding: string; variables: Record<string, string>; variableNames: string[]; needsEncoding: boolean;
  page: FavoritesImportPreviewWindow | null; completion: FolderCompletionWindow | null;
  busy: boolean; error: string | null; errorField: string | null;
  status: FavoritesImportStatus | null; imported: FavoritesImportApplied | null; notice: string | null;
  format: FavoritesExportFormat; overwrite: boolean; exported: FavoritesExported | null;
}
export function interchangeError(error: unknown): FavoritesInterchangeError | undefined {
  const kind = error instanceof CoreError ? error.api.kind : null;
  return kind && typeof kind === "object" && "FavoritesInterchange" in kind ? kind.FavoritesInterchange.error : undefined;
}
export function interchangeMessage(error: FavoritesInterchangeError | undefined): string {
  switch (error?.kind) {
    case "encoding": return "Choose the source file's encoding, then preview again.";
    case "revision_conflict": return "Favorites changed. Review the refreshed preview and confirm Import again.";
    case "digest_conflict": return "The source changed. Preview the file again before importing.";
    case "stale_preview": return "This preview expired. Preview the source again.";
    case "destination_exists": return "A file already exists at this destination. Replace it?";
    case "forbidden_destination": return "Choose another destination. Favorites store files and their backups cannot be overwritten.";
    case "nothing_selected": return "Select at least one available favorite.";
    case "source_unavailable": return "This source is not available on this platform.";
    case "no_store": case "store_load_failed": return "The favorites store is unavailable. Check the manager's store diagnostic.";
    case "invalid_options": return "Check the indicated input and try again.";
    case "limit_exceeded": return "This source exceeds the import limits. Choose a smaller file.";
    case "syntax": return "The file could not be read in this source format. Check the source and encoding.";
    case "cancelled": return "Preview cancelled. Your inputs are retained.";
    case "timeout": return "The operation timed out. Try again.";
    case "io": return error.operation === "write_export" ? "Could not write the export. Check the destination and permissions." : "Could not read the source or favorites store. Check the path and permissions.";
    default: return "The operation failed. Check your inputs and try again.";
  }
}
const pause = () => new Promise(resolve => setTimeout(resolve, 20));
/** Owns one wizard and one bounded observation. Parsing and selection eligibility stay in core. */
export class FavoritesInterchangeController {
  #state: FavoritesInterchangeState;
  #alive = true;
  #read = 0;
  #capture = 0;
  #completionRead = 0;
  #preview?: string;
  #completionIntent?: string;
  #pageRead = 0;
  #choices = new Map<string, boolean>();
  constructor(mode: "import" | "export", private readonly publish: (state: FavoritesInterchangeState) => void, readonly context?: FolderOpenContext,
    private readonly accepted?: (result: FavoritesImportApplied) => Promise<void>, private readonly undoImport?: () => Promise<boolean>) {
    this.#state = { mode, source: "total_commander", sources: IMPORT_SOURCES.filter(s => s.id !== "explorer"), path: "", encoding: "", variables: {}, variableNames: [], needsEncoding: false, page: null, completion: null, busy: false, error: null, errorField: null, status: null, imported: null, notice: null, format: "quickthorn", overwrite: false, exported: null };
  }
  snapshot(): FavoritesInterchangeState { return this.#state; }
  #change(patch: Partial<FavoritesInterchangeState>): void { if (this.#alive) { this.#state = { ...this.#state, ...patch }; this.publish(this.#state); } }
  #cancel(id: string): void { void execute("hotlist.import.cancel", { preview: id }).catch(() => {}); }
  #retire(): void { this.#read++; this.#pageRead++; if (this.#preview) this.#cancel(this.#preview); this.#preview = undefined; }
  #retireCompletion(): void { this.#completionRead++; if (this.#completionIntent) void execute("folders.cancel", { intent: this.#completionIntent }).catch(() => {}); this.#completionIntent = undefined; }
  dispose(): void { this.#alive = false; this.#capture++; this.#retire(); this.#retireCompletion(); }
  async initialize(): Promise<void> {
    if (this.#state.mode === "export") return;
    try {
      const result = await query({ Commands: { query: null } });
      if (!("Commands" in result)) return;
      const available = result.Commands.find(c => c.id === "hotlist.import.preview")?.favorites_import_sources;
      this.#change({ sources: IMPORT_SOURCES.filter(s => s.id !== "explorer" || available?.some(a => a.source === "explorer" && !a.unavailable_reason)) });
    } catch { this.#change({ error: "Could not check source availability. File sources are still available." }); }
  }
  source(source: FavoritesImportSource): void {
    if (!this.#state.sources.some(s => s.id === source)) return;
    this.#retire(); this.#retireCompletion(); this.#capture++;
    this.#change({ source, path: "", page: null, completion: null, needsEncoding: false, encoding: "", variables: {}, variableNames: [], error: null, errorField: null, busy: false });
  }
  path(path: string): void { this.#retire(); this.#retireCompletion(); this.#capture++; this.#change({ path, page: null, completion: null, error: null, errorField: null, busy: false, overwrite: false, exported: null, notice: null }); }
  encoding(encoding: string): void { this.#retire(); this.#change({ encoding, page: null, error: null }); }
  variable(name: string, value: string): void { this.#retire(); this.#change({ variables: { ...this.#state.variables, [name]: value }, page: null, error: null }); }
  async useSelected(): Promise<void> {
    const read = ++this.#capture;
    try {
      const path = await coreCommands.capture(async () => {
        let context = this.context;
        if (!context) {
          const result = await query({ FolderContext: {} });
          if (!("FolderContext" in result)) throw new Error("Could not capture the invoking pane.");
          context = result.FolderContext;
        }
        const source = await pickerFileSource(query, context);
        const result = await query({ ExportFiles: { ...source, require_native: true } });
        if (!("FileExport" in result) || result.FileExport.entries.length !== 1) throw new Error("Choose exactly one file in the invoking pane.");
        const exported = result.FileExport;
        if (exported.pane !== source.pane || exported.tab !== source.tab || exported.source_id !== source.source_id || exported.generation !== source.generation) throw new Error("The selected file changed. Choose it again.");
        if (!exported.entries[0]!.os_path) throw new Error("Choose a file with a native local path.");
        return exported.entries[0]!.os_path;
      });
      if (this.#alive && read === this.#capture) this.path(path);
    } catch (error) { if (read === this.#capture) this.#change({ error: error instanceof CoreError ? "The selection changed or has no native local path. Choose one file again." : error instanceof Error ? error.message : "Could not capture the selected file.", errorField: "path" }); }
  }
  async complete(): Promise<void> {
    this.#retireCompletion();
    const read = this.#completionRead, text = this.#state.path;
    if (!text || this.#state.source === "explorer") return;
    const current = () => this.#alive && read === this.#completionRead;
    try {
      const context = this.context ?? await captureFolderContext();
      const resolved = await execute("folders.resolve", { path: text, context });
      if (!current() || !resolved || !("FolderDestination" in resolved) || resolved.FolderDestination.target.kind !== "local") return;
      const intent = "favorites-import-complete-" + crypto.randomUUID(); this.#completionIntent = intent;
      const result = await execute("folders.complete", { intent, generation: read, text, context, len: 20 });
      if (!result || !("FolderCompletion" in result)) throw new Error();
      let page = result.FolderCompletion;
      while (current()) {
        if (page.intent !== intent || page.generation !== read || page.text !== text) return;
        this.#change({ completion: page });
        if (page.status !== "pending") break;
        await pause(); if (!current()) return;
        const result = await query({ FolderCompletion: { intent, generation: read } });
        if (!("FolderCompletion" in result)) throw new Error();
        page = result.FolderCompletion;
      }
    } catch { if (current()) this.#change({ error: "Could not complete this local path. You can still enter the full file path.", errorField: "path" }); }
  }
  async useCompletion(index: number): Promise<void> {
    const row = this.#state.completion?.rows[index], read = this.#completionRead;
    if (!row || row.destination.target.kind !== "local") return;
    try {
      const native = await pickerDestination(query, { kind: "target", target: row.destination.target, source: row.destination.source }, read);
      if (this.#alive && read === this.#completionRead) this.path(native);
    } catch { if (read === this.#completionRead) this.#change({ error: "This folder has no editable native path. Enter the full source file path.", errorField: "path" }); }
  }
  async preview(retainChoices = false): Promise<void> {
    this.#retire(); this.#retireCompletion(); const read = this.#read;
    if (!retainChoices) this.#choices.clear();
    const current = () => this.#alive && read === this.#read;
    const options = { ...(this.#state.encoding ? { encoding: this.#state.encoding } : {}), ...(Object.keys(this.#state.variables).length ? { variables: { ...this.#state.variables } } : {}) };
    this.#change({ busy: true, page: null, completion: null, error: null, errorField: null, status: null, imported: null, notice: null });
    try {
      const result = await execute("hotlist.import.preview", { source: this.#state.source, ...(this.#state.source === "explorer" ? {} : { path: this.#state.path }), options });
      if (!result || !("FavoritesImportStarted" in result)) throw new Error();
      const id = result.FavoritesImportStarted.preview;
      if (!current()) { this.#cancel(id); return; }
      this.#preview = id;
      while (current()) {
        const result = await query({ FavoritesImportPreview: { preview: id, offset: 0, len: 50 } });
        if (!current()) return;
        if (!("FavoritesImportPreview" in result) || result.FavoritesImportPreview.preview !== id) throw new Error();
        const page = result.FavoritesImportPreview;
        this.#observe(page);
        if (page.state === "failed") { this.#failure(page.error ?? undefined); break; }
        if (page.state === "ready") { if (retainChoices) await this.#selection(read); break; }
        await pause();
      }
    } catch (error) { if (current()) this.#failure(interchangeError(error)); }
    finally { if (current()) this.#change({ busy: false }); }
  }
  #observe(page: FavoritesImportPreviewWindow): void {
    for (const row of page.candidates) {
      if (!row.selectable) this.#choices.delete(row.id);
      else if (!this.#choices.has(row.id)) this.#choices.set(row.id, row.selected);
    }
    const names = [...page.reports, ...page.candidates.flatMap(c => c.notes)].filter(n => n.kind === "variable_unresolved" && n.detail).map(n => n.detail!);
    this.#change({ page, variableNames: [...new Set([...this.#state.variableNames, ...names])].slice(0, 32) });
  }
  selected(row: FavoritesImportCandidate): boolean { return row.selectable && (this.#choices.get(row.id) ?? row.selected); }
  select(id: string, selected: boolean): void {
    if (this.#state.busy || !this.#state.page?.candidates.some(row => row.id === id && row.selectable)) return;
    this.#choices.set(id, selected); this.#change({ error: null });
  }
  async page(offset: number, status: FavoritesImportStatus | null = this.#state.status): Promise<void> {
    const id = this.#preview, owner = this.#read;
    if (!id || this.#state.busy || this.#state.imported) return;
    const read = ++this.#pageRead;
    this.#change({ busy: true, error: null });
    try {
      const result = await query({ FavoritesImportPreview: { preview: id, offset, len: 50, status } });
      if (!this.#alive || owner !== this.#read || read !== this.#pageRead) return;
      if (!("FavoritesImportPreview" in result) || result.FavoritesImportPreview.preview !== id) throw new Error();
      const page = result.FavoritesImportPreview;
      if (page.state !== "ready") { this.#failure(page.error ?? undefined); return; }
      this.#observe(page); this.#change({ status });
    } catch (error) { if (owner === this.#read && read === this.#pageRead) this.#failure(interchangeError(error)); }
    finally { if (owner === this.#read && read === this.#pageRead) this.#change({ busy: false }); }
  }
  /** Walk bounded windows; retain choice IDs only, never the complete candidates. */
  async #selection(owner: number): Promise<string[]> {
    const id = this.#preview, valid = new Map<string, boolean>(), selected: string[] = [];
    for (let offset = 0; ;) {
      const result = await query({ FavoritesImportPreview: { preview: id!, offset, len: 50 } });
      if (!this.#alive || owner !== this.#read) throw new Error();
      if (!("FavoritesImportPreview" in result) || result.FavoritesImportPreview.preview !== id || result.FavoritesImportPreview.state !== "ready") throw new Error();
      const page = result.FavoritesImportPreview;
      for (const row of page.candidates) if (row.selectable) {
        const checked = this.selected(row); valid.set(row.id, checked); if (checked) selected.push(row.id);
      }
      offset += page.candidates.length;
      if (offset >= page.total) break;
      if (!page.candidates.length) throw new Error();
    }
    this.#choices = valid; return selected;
  }
  async apply(): Promise<void> {
    const page = this.#state.page, owner = this.#read;
    if (this.#state.busy || this.#state.imported || page?.state !== "ready" || !page.store_revision) return;
    this.#change({ busy: true, error: null });
    try {
      const select = await this.#selection(owner);
      if (!this.#alive || owner !== this.#read) return;
      const result = await execute("hotlist.import.apply", { preview: page.preview, expected_revision: page.store_revision, select });
      if (!result || !("FavoritesImportApplied" in result)) throw new Error();
      // The confirmed atomic write may finish after Escape. Its manager keeps
      // the durable receipt; the retired wizard still receives no publication.
      await this.accepted?.(result.FavoritesImportApplied);
      if (!this.#alive || owner !== this.#read) return;
      this.#change({ imported: result.FavoritesImportApplied, notice: `Imported ${result.FavoritesImportApplied.favorite_ids.length} favorites.`, error: null });
    } catch (error) {
      if (!this.#alive || owner !== this.#read) return;
      const typed = interchangeError(error);
      if (typed?.kind === "revision_conflict") {
        await this.preview(true);
        if (this.#alive && this.#state.page?.state === "ready") this.#change({ error: interchangeMessage(typed), errorField: "apply" });
      } else this.#failure(typed);
    } finally { if (owner === this.#read) this.#change({ busy: false }); }
  }
  async undo(): Promise<void> {
    if (!this.#state.imported?.undo_token || this.#state.busy) return;
    this.#change({ busy: true, error: null });
    try {
      if (!await this.undoImport?.()) throw new Error();
      this.#change({ imported: null, page: null, notice: "Removed every favorite from this import." });
    } catch { this.#change({ error: "Could not undo this import. Check the manager's store status and try again.", errorField: "undo" }); }
    finally { this.#change({ busy: false }); }
  }
  format(format: FavoritesExportFormat): void { this.#retire(); this.#change({ format, overwrite: false, exported: null, notice: null, error: null }); }
  cancelOverwrite(): void { this.#change({ overwrite: false, error: null }); }
  async export(overwrite = false): Promise<void> {
    if (this.#state.mode !== "export" || this.#state.busy || !this.#state.path || (overwrite && !this.#state.overwrite)) return;
    const owner = ++this.#read;
    this.#change({ busy: true, error: null, errorField: null, overwrite: false, exported: null, notice: null });
    try {
      const result = await execute("hotlist.export", { format: this.#state.format, path: this.#state.path, overwrite });
      if (!this.#alive || owner !== this.#read) return;
      if (!result || !("FavoritesExported" in result)) throw new Error();
      this.#change({ exported: result.FavoritesExported, notice: `Exported ${result.FavoritesExported.written} favorites.` });
    } catch (error) {
      if (!this.#alive || owner !== this.#read) return;
      const typed = interchangeError(error);
      if (typed?.kind === "destination_exists") this.#change({ overwrite: true });
      else this.#change({ error: interchangeMessage(typed), errorField: "path" });
    } finally { if (owner === this.#read) this.#change({ busy: false }); }
  }
  #failure(error: FavoritesInterchangeError | undefined): void {
    this.#change({ error: interchangeMessage(error), errorField: error?.kind === "invalid_options" ? error.field : error?.kind === "encoding" ? "encoding" : "path", ...(error?.kind === "encoding" ? { needsEncoding: true } : {}) });
  }
}
