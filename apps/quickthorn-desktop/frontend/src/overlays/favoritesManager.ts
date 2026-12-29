import { query } from "../api";
import { execute } from "../coreCommandGateway";
import { CoreError } from "../coreError";
import type {
  FavoriteGroup, FavoriteHiddenEntries, FavoriteLanding, FavoriteMutation, FavoriteMutationResult, FavoritePlaceTarget, FavoriteRecord,
  FavoriteSortDirection, FavoriteSortKey, FavoriteTarget, FavoriteViewPreset, FolderOpenContext, HotlistEntry, HotlistWindow,
  NativeVariablePolicy,
} from "../generated/api";
import { DynamicTargetPreview, type DynamicDetail } from "./dynamicTarget";
import { captureFolderContext } from "./hotlist";
import { FavoritesInterchangeController, type FavoritesInterchangeState } from "./favoritesInterchange";

/** A target's arrival preset as form fields. An empty string is "Keep". */
export interface ViewDraft {
  sortKey: "" | FavoriteSortKey;
  sortDirection: FavoriteSortDirection;
  filter: string;
  hidden: "" | FavoriteHiddenEntries;
  landing: "" | FavoriteLanding;
}
/** One place target as form fields: a folder, or one side of a pair. */
export interface FavoriteSideDraft {
  path: string;
  originalPath: string;
  target: FavoriteTarget | null;
  targetKind: "path" | "saved_connection";
  targetType?: "folder" | "dynamic";
  nativeVariables?: NativeVariablePolicy;
  connectionId: string;
  relativePath: string;
  view: ViewDraft;
}
/**
 * The primary side's fields are flat: they are the folder, or a pair's Left
 * side. `right` is a pair's Right side and is empty for a folder.
 */
export interface FavoriteDraft extends FavoriteSideDraft {
  id: string;
  name: string;
  kind: "folder" | "pair";
  right: FavoriteSideDraft;
  groupId: string;
  alias: string;
  quickKey: string;
}
const SIDE_KEYS = ["path", "originalPath", "target", "targetKind", "targetType", "nativeVariables", "connectionId", "relativePath", "view"] as const;
function viewDraft(view?: FavoriteViewPreset | null): ViewDraft {
  return { sortKey: view?.sort?.key ?? "", sortDirection: view?.sort?.direction ?? "asc", filter: view?.filter ?? "", hidden: view?.hidden ?? "", landing: view?.landing ?? "" };
}
/** Fields the form left on Keep are omitted, so an untouched side saves exactly what was observed. */
function viewPreset(view: ViewDraft): FavoriteViewPreset | null {
  const preset: FavoriteViewPreset = {};
  if (view.sortKey) preset.sort = { key: view.sortKey, direction: view.sortDirection };
  if (view.filter) preset.filter = view.filter;
  if (view.hidden) preset.hidden = view.hidden;
  if (view.landing) preset.landing = view.landing;
  return Object.keys(preset).length ? preset : null;
}
function sideDraft(path = "", target: FavoriteTarget | null = null, view?: FavoriteViewPreset | null): FavoriteSideDraft {
  const dynamic = target?.kind === "template" || target?.kind === "remote_template";
  const remote = target?.kind === "saved_connection" || target?.kind === "remote_template";
  const text = dynamic ? target.template : path;
  return {
    path: text, originalPath: text, target, targetKind: remote ? "saved_connection" : "path",
    ...(dynamic ? { targetType: "dynamic" as const, nativeVariables: "literal" as const } : {}),
    connectionId: remote ? target.connection_id : "",
    relativePath: target?.kind === "saved_connection" ? target.relative_path : target?.kind === "remote_template" ? target.template : "", view: viewDraft(view),
  };
}
export type EditorSide = "primary" | "right";
export interface DraftTargetDetail { input: string; detail: DynamicDetail }
function dynamicInput(side: FavoriteSideDraft): FavoriteTarget | null {
  if (side.targetType !== "dynamic") return null;
  return side.targetKind === "saved_connection" ? { kind: "remote_template", connection_id: side.connectionId, template: side.relativePath }
    : { kind: "template", template: side.path };
}
function inputKey(side: FavoriteSideDraft): string { return JSON.stringify([dynamicInput(side), side.nativeVariables ?? "convert"]); }
function savedDynamic(side: FavoriteSideDraft): FavoriteTarget | null {
  const target = dynamicInput(side);
  const saved = side.target;
  if (side.nativeVariables !== "literal" || !target || !saved) return null;
  return target.kind === "template" && saved.kind === "template" && target.template === saved.template
    || target.kind === "remote_template" && saved.kind === "remote_template" && target.template === saved.template && target.connection_id === saved.connection_id ? saved : null;
}
function dynamicRecord(record: FavoriteRecord): boolean {
  return ("target" in record ? [record.target] : [record.left, record.right]).some(target => target.kind === "template" || target.kind === "remote_template");
}
const sideOf = (draft: FavoriteSideDraft): FavoriteSideDraft => Object.fromEntries(SIDE_KEYS.map(key => [key, draft[key]])) as unknown as FavoriteSideDraft;
function draftFrom(entry?: HotlistEntry): FavoriteDraft {
  // A pair entry repeats its left side in `target`/`path` for older readers; `pair` is authoritative.
  const pair = entry?.kind === "pair" ? entry.pair : null;
  const left = pair ? sideDraft(pair.left.path, pair.left.target, pair.left.view) : sideDraft(entry?.path, entry?.target, entry?.view);
  return {
    id: entry?.id ?? "", name: entry?.name ?? "", kind: pair ? "pair" : "folder", ...left,
    right: pair ? sideDraft(pair.right.path, pair.right.target, pair.right.view) : sideDraft(),
    groupId: entry?.group_id ?? "", alias: entry?.alias ?? "", quickKey: entry?.quick_key?.toString() ?? "",
  };
}
/** Which part of a refused place the typed error concerns: a pair names its side, a folder says `view`. */
export function placeErrorPart(draft: FavoriteDraft, field: string | null, message: string | null): { side: "primary" | "right"; part: "filter" | "target" } | null {
  if (draft.kind === "folder") return field === "view" ? { side: "primary", part: "filter" } : null;
  if (field !== "left" && field !== "right") return null;
  return { side: field === "left" ? "primary" : "right", part: /preset filter/i.test(message ?? "") ? "filter" : "target" };
}
type Pending = { kind: "select"; id: string } | { kind: "new" } | { kind: "close" };
export interface FavoritesManagerState {
  page: HotlistWindow | null;
  metadata: HotlistWindow | null;
  original: HotlistEntry | null;
  draft: FavoriteDraft | null;
  dirty: boolean;
  busy: boolean;
  error: string | null;
  errorField: string | null;
  pending: Pending | null;
  feedback: FavoriteMutationResult | null;
  feedbackNotice?: string | null;
  dynamicDetails?: Partial<Record<EditorSide, DraftTargetDetail>>;
}

/** One editor plus one bounded search page; writes use the editor's observed revision. */
export class FavoritesManagerController {
  #state: FavoritesManagerState = { page: null, metadata: null, original: null, draft: null, dirty: false, busy: false, error: null, errorField: null, pending: null, feedback: null };
  #read = 0;
  #selection = 0;
  #alive = true;
  #baseline: FavoriteDraft | null = null;
  #revision = "";
  #filter = "";
  #previews = new Map<EditorSide, { key: string; preview: DynamicTargetPreview }>();
  #context?: Promise<FolderOpenContext>;
  constructor(private readonly publish: (state: FavoritesManagerState) => void, private readonly close: () => void, readonly context?: FolderOpenContext) {}
  snapshot(): FavoritesManagerState { return this.#state; }
  interchange(mode: "import" | "export", publish: (state: FavoritesInterchangeState) => void): FavoritesInterchangeController {
    return new FavoritesInterchangeController(mode, publish, this.context, async result => {
      if (!this.#alive) return;
      this.#revision = result.revision;
      this.#change({ feedback: { revision: result.revision, changed: result.favorite_ids.length > 0, undo_token: result.undo_token }, feedbackNotice: `Imported ${result.favorite_ids.length} favorites.`, error: null, errorField: null });
      await this.search(this.#filter);
      if (this.#alive && !this.#state.dirty) await this.load();
    }, async () => { await this.undo(); return this.#state.feedback === null && !this.#state.error; });
  }
  async refreshShortcutBindings(): Promise<void> {
    const id = this.#state.original?.id;
    if (!id) return;
    const result = await query({ Favorite: { id } });
    if (!this.#alive || this.#state.original?.id !== id || !("Hotlist" in result)) return;
    this.#change({ original: { ...this.#state.original, bindings: result.Hotlist.entries[0]?.bindings ?? [] } });
  }
  #retirePreviews(): void { for (const owner of this.#previews.values()) owner.preview.retire(); this.#previews.clear(); }
  dispose(): void { this.#alive = false; this.#read += 1; this.#selection += 1; this.#retirePreviews(); }
  #change(patch: Partial<FavoritesManagerState>): void {
    if (!this.#alive) return;
    this.#state = { ...this.#state, ...patch }; this.publish(this.#state);
  }
  #failure(error: unknown): void {
    const field = error instanceof CoreError ? error.api.target : null;
    this.#change({ error: error instanceof Error ? error.message : String(error), errorField: field ?? null });
  }
  async search(filter: string, offset = 0): Promise<void> {
    this.#filter = filter;
    const read = ++this.#read;
    const previous = this.#state.page;
    try {
      const result = await query({ Hotlist: { filter, len: 50, offset, expected_revision: offset ? previous?.revision : undefined } });
      if (!this.#alive || read !== this.#read) return;
      if (!("Hotlist" in result)) throw new Error("expected favorite search results");
      this.#change({ page: result.Hotlist });
    } catch (error) { if (read === this.#read) this.#failure(error); }
  }
  async load(id?: string): Promise<void> {
    const selection = ++this.#selection;
    this.#retirePreviews();
    this.#change({ dynamicDetails: {} });
    this.#change({ busy: true, error: null, errorField: null });
    try {
      const result = await query(id ? { Favorite: { id } } : { Hotlist: { offset: 0, len: 0 } });
      if (!this.#alive || selection !== this.#selection) return;
      if (!("Hotlist" in result)) throw new Error("expected favorite editor data");
      const original = id ? result.Hotlist.entries[0] : undefined;
      if (id && original?.id !== id) throw new Error("The selected favorite is no longer available.");
      this.#revision = result.Hotlist.revision;
      this.#baseline = draftFrom(original);
      this.#change({ metadata: result.Hotlist, original: original ?? null, draft: this.#baseline, dirty: false });
      this.#syncPreviews();
    } catch (error) { if (selection === this.#selection) this.#failure(error); }
    finally { if (selection === this.#selection) this.#change({ busy: false }); }
  }
  async initialize(id?: string): Promise<void> {
    await this.search("");
    await this.load(id ?? this.#state.page?.entries[0]?.id ?? undefined);
  }
  async initializeDraft(draft: Partial<FavoriteDraft>): Promise<void> {
    await this.search("");
    await this.load();
    this.edit(draft);
  }
  async invalidate(): Promise<void> {
    if (this.#state.busy) return;
    const selection = this.#selection;
    await this.search(this.#filter);
    if (!this.#alive || selection !== this.#selection || this.#state.busy) return;
    const read = this.#read;
    const page = this.#state.page, metadata = this.#state.metadata;
    if (!page || !metadata) return;
    if (this.#state.dirty) {
      const id = this.#state.original?.id;
      if (id) {
        const selected = page.entries.find(entry => entry.id === id);
        const result = selected ? null : await query({ Favorite: { id } }).catch(error => {
          if (this.#alive && selection === this.#selection && read === this.#read) this.#failure(error);
          return null;
        });
        const current = selected ?? (result && "Hotlist" in result ? result.Hotlist.entries[0] : undefined);
        if (!this.#alive || selection !== this.#selection || read !== this.#read || this.#state.original?.id !== id) return;
        const original = this.#state.original;
        if (current && JSON.stringify([current.kind ?? "folder", current.target, current.pair?.left.target, current.pair?.right.target]) === JSON.stringify([original.kind ?? "folder", original.target, original.pair?.left.target, original.pair?.right.target])) {
          this.#change({ original: { ...this.#state.original, health: current.health, identity: current.identity, bindings: current.bindings } });
        }
      }
      this.#change({ metadata: { ...metadata, mutations_available: page.mutations_available, diagnostic: page.diagnostic },
        error: page.revision !== this.#revision ? "Favorites changed outside this editor. Your draft is retained; reload the store to compare before saving." : this.#state.error,
        errorField: page.revision !== this.#revision ? null : this.#state.errorField });
    } else await this.load(this.#state.original?.id);
  }
  /** Exchange the two stored sides, targets and presets together. */
  swapSides(): void {
    const draft = this.#state.draft;
    if (!draft || draft.kind !== "pair") return;
    this.edit({ ...sideOf(draft.right), right: sideOf(draft) });
  }
  edit(patch: Partial<FavoriteDraft>): void {
    if (!this.#state.draft || this.#state.busy) return;
    const draft = { ...this.#state.draft, ...patch };
    this.#change({ draft, dirty: JSON.stringify(draft) !== JSON.stringify(this.#baseline), error: null, errorField: null });
    this.#syncPreviews();
  }
  #side(side: EditorSide): FavoriteSideDraft | undefined { return side === "right" ? this.#state.draft?.right : this.#state.draft ?? undefined; }
  #syncPreviews(): void {
    for (const side of ["primary", "right"] as const) {
      const draft = this.#side(side);
      if (!draft || (side === "right" && this.#state.draft?.kind !== "pair") || !dynamicInput(draft)) {
        this.#previews.get(side)?.preview.retire(); this.#previews.delete(side);
        if (this.#state.dynamicDetails?.[side]) this.#change({ dynamicDetails: { ...this.#state.dynamicDetails, [side]: undefined } });
      } else if (this.#previews.get(side)?.key !== inputKey(draft)) void this.preview(side);
    }
  }
  async preview(side: EditorSide, allowFilesystem = false): Promise<void> {
    const draft = this.#side(side), target = draft && dynamicInput(draft);
    if (!draft || !target || !this.#alive) return;
    const key = inputKey(draft);
    this.#previews.get(side)?.preview.retire();
    const owner = { key, preview: new DynamicTargetPreview(query, intent => execute("folders.cancel", { intent })) };
    this.#previews.set(side, owner);
    const publish = (detail: DynamicDetail) => {
      if (this.#previews.get(side) === owner && this.#side(side) && inputKey(this.#side(side)!) === key)
        this.#change({ dynamicDetails: { ...this.#state.dynamicDetails, [side]: { input: key, detail } } });
    };
    publish({ resolving: true });
    try {
      this.#context ??= this.context ? Promise.resolve(this.context) : captureFolderContext();
      const context = await this.#context;
      if (!this.#alive || this.#previews.get(side) !== owner) return;
      await owner.preview.start({ source: { kind: "draft", target }, context, native_variables: draft.nativeVariables ?? "convert", allow_filesystem: allowFilesystem }, publish);
    } catch (error) { publish({ resolving: false, error: error instanceof CoreError ? error.api : { kind: "Vfs", reason: String(error), action: null, target: null } }); }
  }
  cancelPreview(side: EditorSide): void {
    this.#previews.get(side)?.preview.retire();
    const previous = this.#state.dynamicDetails?.[side];
    if (previous) this.#change({ dynamicDetails: { ...this.#state.dynamicDetails, [side]: { ...previous, detail: { resolving: false, resolution: previous.detail.resolution,
      error: { kind: { DynamicTarget: { error: { kind: "cancelled" } } }, reason: "Cancellation requested", action: "Retry", target: null } } } } });
  }
  #canonical(side: FavoriteSideDraft, name: EditorSide): FavoriteTarget | null {
    const detail = this.#state.dynamicDetails?.[name];
    return (detail?.input === inputKey(side) ? detail.detail.resolution?.canonical_target : null) ?? savedDynamic(side);
  }
  canSave(): boolean {
    const draft = this.#state.draft;
    return !!draft && !this.#state.busy && this.#state.metadata?.mutations_available !== false
      && (!dynamicInput(draft) || !!this.#canonical(draft, "primary"))
      && (draft.kind !== "pair" || !dynamicInput(draft.right) || !!this.#canonical(draft.right, "right"));
  }
  async select(id: string): Promise<void> {
    if (this.#state.busy) return;
    if (this.#state.dirty) { this.#change({ pending: { kind: "select", id } }); return; }
    await this.load(id);
  }
  async addPath(): Promise<void> {
    if (this.#state.busy) return;
    if (this.#state.dirty) { this.#change({ pending: { kind: "new" } }); return; }
    await this.load();
  }
  requestClose(): void {
    if (this.#state.busy) return;
    if (this.#state.dirty) this.#change({ pending: { kind: "close" } }); else this.close();
  }
  keepEditing(): void { this.#change({ pending: null }); }
  async discard(): Promise<void> {
    const pending = this.#state.pending;
    this.#change({ pending: null, dirty: false });
    if (pending?.kind === "close") this.close();
    else if (pending?.kind === "select") await this.load(pending.id);
    else if (pending?.kind === "new") await this.load();
    else await this.load(this.#state.original?.id);
  }
  async #place(side: FavoriteSideDraft, name: EditorSide): Promise<FavoritePlaceTarget> {
    let target: FavoriteTarget;
    if (dynamicInput(side)) {
      const canonical = this.#canonical(side, name);
      if (!canonical) throw new Error("Wait for a valid canonical template before saving.");
      target = canonical;
    } else if (side.targetKind === "saved_connection") target = { kind: "saved_connection", connection_id: side.connectionId, relative_path: side.relativePath };
    else if (side.target && (side.target.kind === "local" || side.target.kind === "unresolved_legacy") && side.path === side.originalPath) target = side.target;
    else {
      const result = await execute("folders.resolve", { path: side.path, context: this.context });
      if (!result || !("FolderDestination" in result)) throw new Error("expected a typed folder target");
      if (result.FolderDestination.alias) throw new CoreError({ kind: { FavoriteValidation: { field: "target" } }, target: "target", reason: "A favorite target cannot reference an alias. Enter a folder path or choose a saved connection.", action: null });
      target = result.FolderDestination.target;
    }
    const view = viewPreset(side.view);
    return view ? { ...target, view } : target;
  }
  /** The whole observed record: kind, every side and every preset, never a folder rebuilt from one field. */
  async #record(): Promise<FavoriteRecord> {
    const draft = this.#state.draft!;
    // A pair names the side a refusal concerns, as core's own pair validation does.
    const named = async (side: FavoriteSideDraft, name: "left" | "right") => {
      try { return await this.#place(side, name === "left" ? "primary" : "right"); }
      catch (error) { throw draft.kind === "pair" && error instanceof CoreError ? new CoreError({ ...error.api, target: name }) : error; }
    };
    const left = await named(sideOf(draft), "left");
    const right = draft.kind === "pair" ? await named(draft.right, "right") : null;
    if (draft.quickKey && !/^[1-9]$/.test(draft.quickKey))
      throw new CoreError({ kind: { FavoriteValidation: { field: "quick_key" } }, target: "quick_key", reason: "Choose a quick key from 1 to 9, or leave it unassigned.", action: null });
    const common = { id: draft.id, name: draft.name };
    const tail = { group_id: draft.groupId || null, alias: draft.alias || null, quick_key: draft.quickKey ? Number(draft.quickKey) : null };
    return right ? { ...common, kind: "pair", left, right, ...tail } : { ...common, target: left, ...tail };
  }
  async #mutate(command: string, mutation: FavoriteMutation, expectedRevision = this.#revision): Promise<FavoriteMutationResult> {
    const result = await execute(command, { expected_revision: expectedRevision, mutation, ...((mutation.kind === "edit" || mutation.kind === "add") && dynamicRecord(mutation.record) ? { native_variables: "literal" } : {}) });
    if (!result || !("FavoriteMutation" in result)) throw new Error("expected a persisted favorite mutation");
    this.#revision = result.FavoriteMutation.revision;
    this.#change({ feedback: result.FavoriteMutation, feedbackNotice: null, error: null, errorField: null });
    return result.FavoriteMutation;
  }
  async save(): Promise<boolean> {
    if (!this.canSave()) return false;
    this.#change({ busy: true });
    try {
      const record = await this.#record();
      const result = record.id
        ? await this.#mutate("hotlist.edit", { kind: "edit", record })
        : await execute("hotlist.add", { record, expected_revision: this.#revision, ...(dynamicRecord(record) ? { native_variables: "literal" } : {}) });
      if (!result) throw new Error("Favorite persistence did not return a receipt.");
      const saved = "FavoriteMutation" in result ? result.FavoriteMutation : result as FavoriteMutationResult;
      if (!saved.record_id) throw new Error("The saved favorite has no stable address.");
      this.#revision = saved.revision;
      this.#change({ feedback: saved, feedbackNotice: null, dirty: false });
      await this.search(this.#filter); await this.load(saved.record_id);
      return true;
    } catch (error) { this.#failure(error); return false; }
    finally { this.#change({ busy: false }); }
  }
  async remove(): Promise<void> {
    if (!this.#state.original || this.#state.busy || this.#state.dirty) return;
    const removed = this.#state.original;
    this.#change({ busy: true });
    try { await this.#mutate("hotlist.remove", { kind: "remove", id: removed.id }); await this.search(this.#filter); await this.load();
      this.#change({ feedbackNotice: `Removed ${removed.name}.` + (removed.bindings?.length ? ` Shortcuts ${removed.bindings.join(", ")} now refer to a missing favorite. Undo reconnects them; reassign them in Settings → Keymap.` : "") }); }
    catch (error) { this.#failure(error); } finally { this.#change({ busy: false }); }
  }
  async undo(): Promise<void> {
    const receipt = this.#state.feedback;
    if (!receipt?.undo_token || this.#state.busy || this.#state.dirty) return;
    this.#change({ busy: true });
    try {
      this.#revision = receipt.revision;
      await this.#mutate("hotlist.undo", { kind: "undo", token: receipt.undo_token });
      this.#change({ feedback: null, feedbackNotice: null }); await this.search(this.#filter); await this.load();
    } catch (error) { this.#failure(error); } finally { this.#change({ busy: false }); }
  }
  async reorder(id: string, before: string | null): Promise<void> {
    if (this.#state.busy || this.#state.dirty) return;
    this.#change({ busy: true });
    try {
      await this.#mutate("hotlist.reorder", { kind: "reorder", id, before });
      const selected = this.#state.original?.id; await this.search(this.#filter); await this.load(selected);
    } catch (error) { this.#failure(error); } finally { this.#change({ busy: false }); }
  }
  async move(delta: -1 | 1): Promise<void> {
    const detail = this.#state.metadata, id = this.#state.original?.id;
    if (!detail || !id || this.#state.busy || this.#state.dirty || (delta < 0 && detail.offset === 0) || (delta > 0 && detail.offset + 1 >= detail.total)) return;
    try {
      const result = await query({ Hotlist: { offset: detail.offset + (delta < 0 ? -1 : 2), len: 1, expected_revision: this.#revision } });
      if (!("Hotlist" in result)) throw new Error("expected favorite order");
      await this.reorder(id, result.Hotlist.entries[0]?.id ?? null);
    } catch (error) { this.#failure(error); }
  }
  async group(mutation: Extract<FavoriteMutation, { kind: "save_group" | "remove_group" | "reorder_group" }>, expectedRevision: string): Promise<boolean> {
    if (this.#state.busy || this.#state.dirty) return false;
    this.#change({ busy: true });
    try {
      await this.#mutate(mutation.kind === "save_group" ? "hotlist.group_save" : mutation.kind === "remove_group" ? "hotlist.group_remove" : "hotlist.group_reorder", mutation, expectedRevision);
      const selected = this.#state.original?.id; await this.search(this.#filter); await this.load(selected); return true;
    } catch (error) { this.#failure(error); return false; } finally { this.#change({ busy: false }); }
  }
  async reloadKeepingDraft(): Promise<void> {
    if (this.#state.busy) return;
    const draft = this.#state.draft, dirty = this.#state.dirty;
    this.#change({ busy: true });
    try {
      await execute("hotlist.refresh");
      await this.search(this.#filter); await this.load(this.#state.original?.id);
      if (dirty && draft) {
        this.#change({ draft, dirty: true, error: "Store reloaded. Your draft is retained; compare it with the saved version before saving.", errorField: null });
        this.#syncPreviews();
      }
    } catch (error) { this.#failure(error); } finally { this.#change({ busy: false }); }
  }
}

export function groupMove(groups: readonly FavoriteGroup[], id: string, delta: -1 | 1): Extract<FavoriteMutation, { kind: "reorder_group" }> | null {
  const index = groups.findIndex(group => group.id === id);
  if (index < 0 || index + delta < 0 || index + delta >= groups.length) return null;
  return { kind: "reorder_group", id, before: groups[index + (delta < 0 ? -1 : 2)]?.id ?? null };
}
