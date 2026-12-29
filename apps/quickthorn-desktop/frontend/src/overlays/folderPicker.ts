import { query } from "../api";
import { coreCommands, execute } from "../coreCommandGateway";
import { CoreError } from "../coreError";
import type {
  ApiError, DynamicPairExpectation, DynamicResolutionProgress, DynamicTargetObservation, HotlistCreateMissingFolderArgs, MissingFolderPlan, MissingFolderCreationResult, PairSide, ResolvedAliasPath, FolderExistingTab, FolderOpenContext, FolderOpenMode, FolderOpenResult, FolderResolveArgs,
  FolderSearchPairRow, FolderSearchRow, FolderSearchSource, FolderSearchWindow, FolderSuggestionsStatus, ForgetSuggestionOutcome, GroupNothingOpened, GroupOpenResult, PairOpenResult, PaneSide,
} from "../generated/api";
import { displayPath } from "../nativePath";
import { openFolder } from "./hotlist";
import { waitForFolderOpen } from "./hotlist";
import type { FavoriteMutationResult, FavoriteRelocationChoice, HotlistRelocateArgs } from "../generated/api";
import { relocationMessage, relocationConfirmationMessage, type RelocationPromptState } from "./favoriteRelocation";
import { aliasError, aliasErrorText, aliasExpectation } from "./aliasPath";
import { recentFoldersMessage } from "./suggestionSettings";
import { errorKind, GROUP_TAB_LIMIT, groupExceedsLimit, openGroup, openPair, pairFailureText, type PairOptions } from "./places";
import { DynamicTargetPreview, detailDestination, dynamicError, resolvedDestination, type DynamicDetail } from "./dynamicTarget";

export interface MissingFolderHandoff {
  args: Omit<HotlistCreateMissingFolderArgs, "confirmed">;
  plan: MissingFolderPlan;
}
interface CreationWork { retired: boolean; intent: string; timer?: ReturnType<typeof setTimeout>; wake?: () => void }

export const FOLDER_SOURCES: readonly { id: FolderSearchSource; label: string }[] = [
  { id: "all", label: "All" }, { id: "favorites", label: "Favorites" },
  { id: "recent", label: "Recent" }, { id: "open_tabs", label: "Open tabs" },
];

/** The Suggested filter exists only while core reports usable, non-empty suggestions. */
export function folderSources(suggestions: boolean, project = false): readonly { id: FolderSearchSource; label: string }[] {
  return [...FOLDER_SOURCES.slice(0, 2), ...(project ? [{ id: "project" as const, label: "Project" }] : []),
    ...(suggestions ? [{ id: "suggested" as const, label: "Suggested" }] : []), ...FOLDER_SOURCES.slice(2)];
}

/** A learned row that is not a saved favorite (favorites never show as Suggested). */
export function isSuggestion(row: FolderSearchRow): boolean {
  return !!row.suggested && !row.favorite_id;
}

/** Core's observation says suggestions are on and there is something to show. */
export function suggestionsVisible(status: FolderSuggestionsStatus | undefined, total: number): boolean {
  return !!status && (status.kind === "enabled" || status.kind === "recovered_from_corruption") && total > 0;
}

/** The empty All view's Suggested band: the first learned non-favorite row heads it. */
export function suggestedHeadId(page: FolderSearchWindow | null): string | null {
  if (!page || page.text.trim() || page.source !== "all") return null;
  return page.rows.find(isSuggestion)?.id ?? null;
}

/** Classification only. Rust resolves and validates every address. */
export function isExplicitFolderPath(text: string): boolean {
  return /^(?:[/\\~]|\.\.?[/\\]|[A-Za-z]:|[^\s]+:\/\/)/.test(text);
}

export function folderRowAction(row: FolderSearchRow, pane?: PaneSide): string {
  return row.switch_tab ? `Switch to ${row.switch_tab.pane} tab` : pane ? `Open in ${pane} pane` : "Open folder";
}

/** Presentation only; full paths remain in details, Copy path and exact targets. */
export function folderDisplayPath(path: string): string {
  const shown = displayPath(path);
  if (shown.length <= 64) return shown;
  const separator = shown.includes("\\") && !shown.includes("/") ? "\\" : "/";
  return "…" + separator + shown.split(/[/\\]/).filter(Boolean).slice(-3).join(separator);
}

/** A saved server row: "SFTP connection", or "SMB connection · connected". */
export function connectionLabel(row: FolderSearchRow): string | null {
  const connection = row.connection;
  if (!connection) return null;
  return connection.kind.toUpperCase() + " connection" + (connection.connected ? " · connected" : "");
}

export function folderRowSources(row: FolderSearchRow): string {
  return [row.favorite_id ? "Favorite" : null, row.project ? "Project" : null, row.dynamic ? "Dynamic" : null, isSuggestion(row) ? "Suggested" : null, row.recent ? "Recent" : null,
    ...row.existing_tabs.map(tab => `Open in ${tab.pane} tab`),
    row.availability.kind === "connection_required" ? "Connect on Open" : null,
    row.availability.kind === "repair" ? "Needs repair" : null,
  ].filter(Boolean).join(" · ");
}

export interface FolderPickerState {
  /** A core-issued capture renewed only after this picker's successful navigation. */
  context?: FolderOpenContext;
  text: string;
  source: FolderSearchSource;
  page: FolderSearchWindow | null;
  selectedId: string | null;
  selectionMissing: boolean;
  loading: boolean;
  opening: boolean;
  error: string | null;
  refusal: ApiError | null;
  progress: FolderOpenResult | null;
  relocation?: RelocationPromptState;
  failedRowId?: string | null;
  creationPrompt?: MissingFolderHandoff;
  creationSubmitted?: boolean;
  creation?: MissingFolderCreationResult;
  creationError?: string;
  /** The current alias outcome came from a refused commit, not a text query. */
  aliasChanged?: boolean;
  details?: Partial<Record<"folder" | PairSide, DynamicDetail>>;
  resolutionChanged?: boolean;
  aliasDetail?: DynamicDetail;
  aliasObservation?: DynamicTargetObservation;
  placeIntent?: string;
  placeProgress?: DynamicResolutionProgress;
  canCancelOpening?: boolean;
  /** A pair or group activation is awaiting core's preparation/receipt. */
  openingPlace?: boolean;
  /** The pair activation that core refused synchronously, kept for repair and retry. */
  failedPair?: string | null;
  /** Why a group opened nothing: each attempted entry's typed cause. */
  groupFailure?: GroupNothingOpened | null;
  /** A group larger than one activation opens, awaiting the user's confirmation. */
  truncation?: { groupId: string; name: string; eligible: number; limit: number } | null;
}

/** Holds one bounded result window; query revisions and ranking belong to core. */
export class FolderPickerController {
  #state: FolderPickerState = {
    text: "", source: "all", page: null, selectedId: null, selectionMissing: false,
    loading: false, opening: false, error: null, refusal: null, progress: null,
  };
  #read = 0;
  #retainedSelectionId: string | null = null;
  #alive = true;
  #opening: AbortController | null = null;
  #openIntent: string | undefined;
  #previews = new Map<"folder" | PairSide, DynamicTargetPreview>();
  #retry: { mode: FolderOpenMode; destination: FolderResolveArgs; existingTab?: FolderExistingTab; alias?: ResolvedAliasPath } | null = null;
  #missing = new Map<"folder" | PairSide, MissingFolderHandoff>();
  #creationWork?: CreationWork;
  #relocationPoll?: AbortController;
  #relocationOwner = 0;
  #relocationExpiry?: ReturnType<typeof setTimeout>;
  #relocationFavorite?: string;
  #refreshAfterRelocation = false;

  constructor(private capturedContext: FolderOpenContext, private readonly publish: (state: FolderPickerState) => void) {}

  get context(): FolderOpenContext { return this.capturedContext; }

  snapshot(): FolderPickerState { return this.#state; }
  selected(): FolderSearchRow | null {
    return this.#state.page?.rows.find(row => row.id === this.#state.selectedId) ?? null;
  }
  /** Pairs are a separate list; a pair is never read as a folder row. */
  selectedPair(): FolderSearchPairRow | null {
    return this.#state.page?.pairs?.find(pair => pair.id === this.#state.selectedId) ?? null;
  }

  /** Adopt the same failed activation, without starting a new lookup or invalidating its token. */
  async adoptRelocation(result: FolderOpenResult, outside = false, mode: FolderOpenMode = this.#retry?.mode ?? "current"): Promise<void> {
    const observation = result.relocation;
    if (!observation || !this.#alive) return;
    const owner = ++this.#relocationOwner;
    this.#relocationPoll?.abort();
    let revision = this.#state.page?.store_revision;
    if (outside) {
      this.#relocationFavorite = observation.favorite_id;
      const reply = await query({ Favorite: { id: observation.favorite_id } });
      if (!this.#alive || owner !== this.#relocationOwner || !("Hotlist" in reply)) return;
      const favorite = reply.Hotlist.entries.find(entry => entry.id === observation.favorite_id);
      const page = this.#state.page;
      if (favorite && page) {
        const row = page.rows.find(row => row.favorite_id === favorite.id) ?? { ...favorite, favorite_id: favorite.id, existing_tabs: [], recent: false, availability: { kind: "ready" as const } };
        this.#change({ page: { ...page, rows: [row, ...page.rows.filter(other => other.id !== row.id)].slice(0, 50) }, selectedId: row.id, selectionMissing: false });
      }
      revision = reply.Hotlist.revision;
    }
    this.#openIntent = undefined;
    this.#change({ progress: result, error: result.error?.reason ?? "Folder could not be opened", refusal: result.error ?? null,
      relocation: { observation, mode, revision: revision ?? "", visible: observation.status === "offered", submitting: false,
        canUpdate: observation.status === "offered" && revision !== undefined, canOpenOnce: observation.status === "offered" && revision !== undefined,
        ...(observation.status === "offered" ? { expiresAt: observation.expires_at } : {}), message: relocationMessage(observation) } });
    this.#armRelocationExpiry();
  }
  #armRelocationExpiry(): void {
    clearTimeout(this.#relocationExpiry);
    const prompt = this.#state.relocation, owner = this.#relocationOwner;
    if (!prompt?.expiresAt || prompt.submitting || (!prompt.canUpdate && !prompt.canOpenOnce)) return;
    const deadline = Date.parse(prompt.expiresAt);
    if (!Number.isFinite(deadline)) return;
    const remaining = deadline - Date.now();
    if (remaining <= 0) {
      this.#change({ relocation: { ...prompt, canUpdate: false, canOpenOnce: false, message: "This relocation offer expired. Open the favorite again." } });
    } else this.#relocationExpiry = setTimeout(() => {
      if (this.#alive && owner === this.#relocationOwner) this.#armRelocationExpiry();
    }, Math.min(remaining, 2_147_483_647));
  }
  closeRelocation(): boolean {
    const prompt = this.#state.relocation;
    if (!prompt || prompt.submitting) return false;
    clearTimeout(this.#relocationExpiry);
    this.#change({ relocation: { ...prompt, visible: false, canUpdate: false, canOpenOnce: false,
      message: !prompt.result && prompt.observation.status === "offered" ? "Favorite path unchanged. The original folder could not be opened." : prompt.message } });
    return true;
  }
  relocationUndone(receipt: FavoriteMutationResult): void {
    const prompt = this.#state.relocation;
    if (!prompt?.mutation || prompt.mutation.revision !== receipt.revision || prompt.mutation.undo_token !== receipt.undo_token) return;
    // Metadata Undo does not cancel navigation. Its old poll can finish, but
    // cannot overwrite the newer persisted feedback.
    this.#relocationOwner += 1;
    this.#change({ relocation: { ...prompt, mutation: undefined, message: "Undone. The favorite's previous path was restored." } });
  }
  async confirmRelocation(choice: FavoriteRelocationChoice): Promise<void> {
    const prompt = this.#state.relocation;
    if (!prompt || prompt.submitting || prompt.observation.status !== "offered" || !(choice === "update_and_open" ? prompt.canUpdate : prompt.canOpenOnce)) return;
    const args: HotlistRelocateArgs = { id: prompt.observation.favorite_id, token: prompt.observation.token, choice, expected_revision: prompt.revision };
    clearTimeout(this.#relocationExpiry);
    const owner = this.#relocationOwner;
    const read = this.#read;
    const publish = (relocation: RelocationPromptState) => {
      if (this.#alive && owner === this.#relocationOwner) this.#change({ relocation });
    };
    this.#change({ relocation: { ...prompt, submitting: true } });
    try {
      const reply = await execute("hotlist.relocate", args);
      if (!this.#alive || owner !== this.#relocationOwner) return;
      if (!reply || !("FavoriteRelocation" in reply)) throw new Error("Expected a FavoriteRelocation result");
      const result = reply.FavoriteRelocation;
      const committed = result.status === "updated", opened = committed || result.status === "open_once";
      const next: RelocationPromptState = { ...prompt, result, submitting: false, visible: !opened, canUpdate: false,
        canOpenOnce: result.status === "revision_conflict" && result.open_once_available,
        ...(result.status === "revision_conflict" ? { expiresAt: result.expires_at } : {}),
        ...(committed ? { mutation: result.mutation } : {}), ...(opened ? { open: result.open } : {}), message: relocationConfirmationMessage(result) };
      const abort = opened ? new AbortController() : undefined;
      if (abort) this.#relocationPoll = abort;
      publish(next);
      if (owner === this.#relocationOwner) this.#armRelocationExpiry();
      if (!opened && this.#refreshAfterRelocation) {
        this.#refreshAfterRelocation = false;
        void this.refresh();
      }
      if (!opened || !abort) return;
      try {
        const open = await waitForFolderOpen(result.open, abort.signal, open => publish({ ...next, open }));
        if (!open.relocation && !open.error && ["opened", "unchanged", "switched"].includes(open.status) && open.tab != null) {
          await this.#renewRelocationContext(open, prompt, owner, read, abort.signal);
        }
        const message = open.relocation
          ? (committed ? "Saved. " : "Favorite unchanged. ") + (open.error?.reason ?? "Folder could not be opened") + " " + relocationMessage(open.relocation)
          : committed ? "Saved. Folder opened." : "Opened once. Favorite unchanged.";
        publish({ ...next, open, message });
      } catch (error) {
        if (!abort.signal.aborted) publish({ ...next, message: (committed ? "Saved. " : "Favorite unchanged. ") + (error instanceof Error ? error.message : String(error)) });
      } finally {
        if (this.#relocationPoll === abort) {
          this.#relocationPoll = undefined;
          if (this.#alive && owner === this.#relocationOwner) {
            this.#refreshAfterRelocation = false;
            void this.refresh();
          }
        }
      }
    } catch (error) {
      // Transport failure is uncertain: never revive a possibly consumed token.
      publish({ ...prompt, submitting: false, canUpdate: false, canOpenOnce: false, message: "Could not confirm relocation. " + (error instanceof Error ? error.message : String(error)) });
      if (this.#refreshAfterRelocation) { this.#refreshAfterRelocation = false; void this.refresh(); }
    }
  }
  async #renewRelocationContext(open: FolderOpenResult, prompt: RelocationPromptState, owner: number, read: number, signal: AbortSignal): Promise<void> {
    if (prompt.observation.status !== "offered") return;
    const original = this.context, mode = prompt.mode ?? "current", candidate = prompt.observation.candidate;
    const current = () => this.#alive && owner === this.#relocationOwner && read === this.#read && !signal.aborted;
    const same = (left: FolderOpenContext["source"], right: FolderOpenContext["source"]) => left.pane === right.pane && left.tab === right.tab && left.route_generation === right.route_generation;
    const renewed = await coreCommands.capture(async () => {
      if (!current()) return;
      const keepsOrigin = ["new_tab", "other_new_tab", "switch_tab"].includes(mode);
      let next: FolderOpenContext | undefined;
      if (!keepsOrigin) {
        const capture = await query({ FolderContext: { pane: original.source.pane } });
        if (!current() || !("FolderContext" in capture)) return;
        next = capture.FolderContext;
      }
      const result = await query("Workspace");
      if (!current() || !("Workspace" in result)) return;
      const pane = [result.Workspace.left, result.Workspace.right].find(pane => pane.active_tab === open.tab && pane.tabs.some(tab => tab.tab === open.tab && tab.path === candidate));
      const otherMode = mode === "other" || mode === "other_new_tab";
      if (!pane || (mode !== "switch_tab" && pane.side !== (otherMode ? original.other.pane : original.source.pane))) return;
      // New-tab/switch actions did not navigate the captured origin tabs.
      // Keep those exact captures, including their existing stale-route fences.
      if (keepsOrigin) return original;
      const expected = otherMode ? original.other : original.source;
      if (open.tab !== expected.tab || !next) return;
      const landed = otherMode ? next.other : next.source;
      if (landed.tab !== open.tab || landed.pane !== expected.pane || !same(otherMode ? next.source : next.other, otherMode ? original.source : original.other)) return;
      // Revalidate the core-issued route after the bounded workspace read.
      await query({ FolderFavoriteDraft: { source: landed } });
      return current() ? next : undefined;
    });
    if (!current() || !renewed) return;
    this.capturedContext = renewed;
    ++this.#read;
    this.#change({ context: renewed });
  }
  #ids(page: FolderSearchWindow | null = this.#state.page): string[] {
    return [...(page?.rows.map(row => row.id) ?? []), ...(page?.pairs?.map(pair => pair.id) ?? [])];
  }
  #change(patch: Partial<FolderPickerState>): void {
    if (!this.#alive) return;
    this.#state = { ...this.#state, ...patch };
    this.publish(this.#state);
  }

  async search(text: string, source: FolderSearchSource, offset = 0, preserveSelection = false, keepFailure = false): Promise<void> {
    if (this.#state.creationPrompt || this.#state.relocation?.submitting) return;
    const read = ++this.#read;
    const previous = this.#state;
    const changed = previous.text !== text || previous.source !== source;
    if (changed) this.#relocationFavorite = undefined;
    this.#retireDetails(changed || offset !== (previous.page?.offset ?? 0));
    if (changed) this.#retry = null;
    const revision = offset > 0 && previous.text === text && previous.source === source
      ? previous.page?.revision : undefined;
    const failure = keepFailure && !changed && !!(previous.failedRowId || previous.failedPair || previous.refusal || previous.groupFailure);
    this.#change({ text, source, loading: true, ...(failure ? {} : { error: null, refusal: null, groupFailure: null }), aliasChanged: false, ...(changed ? { progress: null } : {}) });
    try {
      const result = await query({ FolderSearch: { query: { text, source, offset, len: 50, alias_len: 20, generation: read, expected_revision: revision, context: this.context.source } } });
      if (!this.#alive || read !== this.#read) return;
      if (!("FolderSearch" in result)) throw new Error("expected a FolderSearch result");
      let page = result.FolderSearch;
      if (this.#relocationFavorite && preserveSelection && !changed) {
        // The original favorite can be outside this ranked page. Refresh that
        // one cached record as well, retaining a bounded presentation row.
        const reply = await query({ Favorite: { id: this.#relocationFavorite } });
        if (!this.#alive || read !== this.#read) return;
        const favorite = "Hotlist" in reply ? reply.Hotlist.entries.find(entry => entry.id === this.#relocationFavorite) : undefined;
        if (favorite) {
          const row = page.rows.find(row => row.favorite_id === favorite.id) ?? { ...favorite, favorite_id: favorite.id, existing_tabs: [], recent: false, availability: { kind: "ready" as const } };
          page = { ...page, rows: [row, ...page.rows.filter(other => other.id !== row.id)].slice(0, 50) };
        }
      }
      const previousId = preserveSelection ? this.#state.selectedId ?? this.#retainedSelectionId : null;
      const ids = this.#ids(page);
      // A missing id stays unselected so Enter cannot open a different row.
      // The same id is selected again when a later refresh brings it back.
      const selectedId = previousId !== null ? (ids.includes(previousId) ? previousId : null) : ids[0] ?? null;
      this.#retainedSelectionId = previousId !== null && selectedId === null ? previousId : null;
      this.#change({ page, selectedId, selectionMissing: this.#retainedSelectionId !== null, loading: false,
        ...(failure && this.#retainedSelectionId !== null ? { error: null, refusal: null } : {}) });
    } catch (error) {
      if (read === this.#read) this.#change({ loading: false, refusal: null, failedRowId: null, failedPair: null, error: error instanceof Error ? error.message : String(error) });
    }
  }

  /** `keepFailure`: a store change the user did not make here, such as core recording a failed open, must not wipe that failure. */
  async refresh(selectedId?: string, keepFailure = false): Promise<void> {
    if (this.#state.relocation?.submitting || this.#relocationPoll) { this.#refreshAfterRelocation = true; return; }
    // A durable mutation can explicitly hand selection to its returned owner.
    // Retain that id if an intervening pending page does not contain it yet.
    if (selectedId !== undefined) {
      this.#retainedSelectionId = selectedId;
      this.#change({ selectedId: null, selectionMissing: true });
    }
    await this.search(this.#state.text, this.#state.source, 0, true, keepFailure);
  }
  select(id: string): void {
    if (this.#state.creationPrompt || this.#state.relocation?.submitting || this.#state.loading || this.#state.opening || !this.#ids().includes(id)) return;
    this.#retainedSelectionId = null;
    this.#retry = null;
    this.#retireDetails();
    this.#change({ selectedId: id, selectionMissing: false, error: null, refusal: null, progress: null, failedPair: null, failedRowId: null, groupFailure: null });
    const row = this.selected(), pair = this.selectedPair();
    if (row?.dynamic?.class === "no_io") void this.preview();
    if (pair) for (const side of ["left", "right"] as const) if (pair[side].dynamic?.class === "no_io") void this.preview(side);
  }
  async #retireActivation(): Promise<void> {
    this.#missing.clear();
    const intent = this.#openIntent; this.#openIntent = undefined;
    if (intent) try { await execute("folders.cancel", { intent }); } catch { /* The owner is retired even if its workspace has closed. */ }
  }
  #retireDetails(retireActivation = true): void {
    if (retireActivation) this.#missing.clear();
    if (retireActivation) { this.#opening?.abort(); this.#retireActivation(); }
    for (const preview of this.#previews.values()) preview.retire();
    this.#previews.clear();
    this.#change({ details: {}, resolutionChanged: false, aliasDetail: undefined, aliasObservation: undefined, placeIntent: undefined, placeProgress: undefined });
  }
  /** An alias-name row was explicitly selected; classification is cached core data. */
  async selectAlias(): Promise<void> {
    const entry = this.#state.page?.entry, read = this.#read;
    const error = entry?.kind === "alias" && entry.outcome.kind === "error" ? entry.outcome.error : null;
    if (error?.kind !== "dynamic_target") return;
    try {
      const reply = await query({ Favorite: { id: error.favorite_id } });
      if (!this.#alive || read !== this.#read || !("Hotlist" in reply)) return;
      const dynamic = reply.Hotlist.entries.find(row => row.id === error.favorite_id)?.dynamic;
      if (!dynamic) return;
      this.#change({ aliasObservation: dynamic });
      if (dynamic.class === "no_io") await this.previewAlias(false);
    } catch (error) { if (this.#alive && read === this.#read) this.#change({ error: error instanceof Error ? error.message : String(error) }); }
  }
  async previewAlias(allowFilesystem = true): Promise<void> {
    const entry = this.#state.page?.entry;
    const error = entry?.kind === "alias" && entry.outcome.kind === "error" ? entry.outcome.error : null;
    const id = error?.kind === "dynamic_target" ? error.favorite_id : this.#state.aliasDetail?.resolution?.source.kind === "favorite" ? this.#state.aliasDetail.resolution.source.id : null;
    if (!id || this.#state.opening) return;
    const text = this.#state.text, read = this.#read;
    this.#previews.get("folder")?.retire();
    const preview = new DynamicTargetPreview(query, intent => execute("folders.cancel", { intent }));
    this.#previews.set("folder", preview);
    const result = await preview.start({ source: { kind: "favorite", id }, context: this.context, allow_filesystem: allowFilesystem }, detail => this.#change({ aliasDetail: detail }));
    if (!resolvedDestination(result) || !this.#alive || read !== this.#read || this.#previews.get("folder") !== preview) return;
    try {
      const reply = await execute("folders.resolve", { path: text, context: this.context, dynamic_resolution: { intent: result!.intent, generation: result!.generation } });
      if (!this.#alive || read !== this.#read || this.#previews.get("folder") !== preview) return;
      if (!reply || !("FolderDestination" in reply) || !reply.FolderDestination.alias) throw new Error("Expected a resolved alias destination");
      const page = this.#state.page!;
      this.#change({ aliasChanged: true, error: null, refusal: null, page: { ...page, entry: { kind: "alias", outcome: { kind: "resolved", resolution: reply.FolderDestination.alias } } } });
    } catch (error) {
      if (read === this.#read) this.#change({ aliasDetail: { resolving: false, error: error instanceof CoreError ? error.api : { kind: "Vfs", reason: String(error), action: null, target: null } } });
    }
  }
  async preview(side?: PairSide, allowFilesystem = false): Promise<void> {
    const row = this.selected(), pair = this.selectedPair(), key = side ?? "folder";
    const id = side ? pair?.id : row?.favorite_id;
    if (!id || !(side ? pair?.[side].dynamic : row?.dynamic) || this.#state.opening) return;
    let preview = this.#previews.get(key);
    if (!preview) { preview = new DynamicTargetPreview(query, intent => execute("folders.cancel", { intent })); this.#previews.set(key, preview); }
    await preview.start({ source: { kind: "favorite", id, ...(side ? { side } : {}) }, context: this.context, allow_filesystem: allowFilesystem }, detail => {
      this.#change({ details: { ...this.#state.details, [key]: detail } });
    });
  }
  cancelPreview(side?: PairSide): void {
    const key = side ?? "folder"; this.#previews.get(key)?.retire(); this.#previews.delete(key);
    const detail: DynamicDetail = { resolving: false, error: { kind: { DynamicTarget: { error: { kind: "cancelled" } } }, reason: "Cancellation requested", action: "Retry", target: null } };
    this.#change({ details: { ...this.#state.details, [key]: detail }, ...(this.#state.aliasDetail ? { aliasDetail: detail } : {}) });
  }
  move(delta: number): void {
    const ids = this.#ids();
    const index = ids.indexOf(this.#state.selectedId ?? "");
    const id = ids[Math.max(0, Math.min(ids.length - 1, index + delta))];
    if (id) this.select(id);
  }
  cancelOpening(): void { this.#opening?.abort(); this.#retireActivation(); }
  dispose(): void {
    clearTimeout(this.#relocationExpiry);
    this.#relocationOwner += 1;
    this.#relocationPoll?.abort();
    const work = this.#creationWork;
    if (work) { work.retired = true; clearTimeout(work.timer); work.wake?.(); }
    this.cancelOpening(); this.#retireDetails(); this.#alive = false; this.#read += 1;
  }

  creationHandoff(side?: PairSide): MissingFolderHandoff | undefined { return this.#missing.get(side ?? "folder"); }
  beginCreation(side?: PairSide): void {
    const handoff = this.creationHandoff(side);
    if (handoff && !this.#state.opening) this.#change({ creationPrompt: handoff, creationSubmitted: false, creation: undefined, creationError: undefined });
  }
  closeCreation(): void {
    if (this.#state.creationSubmitted && !this.#state.creationError && (!this.#state.creation || this.#state.creation.status === "pending")) { this.cancelCreation(); return; }
    this.#change({ creationPrompt: undefined });
  }
  cancelCreation(): void {
    const intent = this.#state.creationPrompt?.args.intent;
    if (intent) void execute("folders.cancel", { intent }).catch(error => this.#change({ creationError: String(error) }));
  }
  async confirmCreation(): Promise<MissingFolderCreationResult | null> {
    const handoff = this.#state.creationPrompt;
    if (!handoff || this.#state.creationSubmitted) return null;
    const work: CreationWork = { retired: false, intent: handoff.args.intent };
    this.#missing.clear();
    this.#creationWork = work;
    this.#change({ creationSubmitted: true, creationError: undefined });
    try {
      let reply = await execute("hotlist.create_missing_folder", { ...handoff.args, confirmed: true });
      for (;;) {
        if (work.retired || !this.#alive) { await execute("folders.cancel", { intent: work.intent }); return null; }
        if (!reply || !("MissingFolderCreation" in reply) || reply.MissingFolderCreation.intent !== work.intent) throw new Error("Expected this missing-folder creation result");
        const result = reply.MissingFolderCreation;
        this.#change({ creation: result });
        if (result.status !== "pending") return result;
        await new Promise<void>(resolve => { work.wake = resolve; work.timer = setTimeout(resolve, 20); });
        work.wake = undefined;
        if (work.retired || !this.#alive) return null;
        reply = await query({ MissingFolderCreation: { intent: work.intent } });
      }
    } catch (error) {
      if (work.retired || !this.#alive) { await execute("folders.cancel", { intent: work.intent }).catch(() => {}); return null; }
      await execute("folders.cancel", { intent: work.intent }).catch(() => {});
      this.#change({ creationError: error instanceof Error ? error.message : String(error), refusal: error instanceof CoreError ? error.api : null }); return null;
    } finally { if (this.#creationWork === work) this.#creationWork = undefined; }
  }

  async activate(mode?: FolderOpenMode, destination?: FolderResolveArgs, existingTab?: FolderExistingTab, alias?: ResolvedAliasPath): Promise<FolderOpenResult | null> {
    if (this.#state.creationPrompt || this.#state.relocation?.visible || this.#state.relocation?.submitting || this.#state.opening || this.#state.loading) return null;
    const row = this.selected();
    if (!destination && !row) return null;
    const defaultMode = row?.switch_tab && !destination ? "switch_tab" : "current";
    const target = destination ?? (row!.favorite_id ? { favorite_id: row!.favorite_id } : row!.project ? { project: row!.id } : { target: row!.target });
    const switchTab = existingTab ?? (alias ? alias.existing_tabs?.[0] : row?.switch_tab ?? row?.existing_tabs[0]);
    if ((mode ?? defaultMode) === "switch_tab" && alias && !switchTab) return null;
    const abort = new AbortController();
    this.#relocationOwner += 1; this.#relocationPoll?.abort();
    clearTimeout(this.#relocationExpiry);
    this.#change({ relocation: undefined });
    const expected = !destination || target.favorite_id === row?.favorite_id ? detailDestination(this.#state.details?.folder)?.target : undefined;
    for (const [key, detail] of Object.entries(this.#state.details ?? {})) if (detail?.resolving) this.#previews.get(key as "folder" | PairSide)?.retire();
    const text = this.#state.text;
    this.#opening = abort;
    this.#retireActivation();
    const intent = `favorite-open-${crypto.randomUUID()}`;
    this.#openIntent = intent;
    this.#retry = { mode: mode ?? defaultMode, destination: target, existingTab: switchTab, alias };
    this.#change({ opening: true, error: null, refusal: null, progress: null, failedRowId: null });
    try {
      const receipt = await openFolder({
        intent, context: this.context,
        destination: { ...target, context: this.context, source: this.#state.source, ...(alias?.dynamic_resolution ? { dynamic_resolution: alias.dynamic_resolution } : {}) },
        mode: mode ?? defaultMode,
        alias_expectation: alias ? aliasExpectation(alias) : undefined,
        existing_tab: (mode ?? defaultMode) === "switch_tab" ? switchTab : undefined,
        expected,
      }, abort.signal, progress => this.#change({ progress }), true);
      if (!this.#alive || abort.signal.aborted) return null;
      if (receipt.relocation) { await this.adoptRelocation(receipt); return null; }
      if (receipt.resolution) this.#change({ details: { ...this.#state.details, folder: { resolving: false, resolution: receipt.resolution,
        error: receipt.error ?? (receipt.resolution.outcome?.kind === "error" ? receipt.resolution.outcome.error : undefined) } } });
      else if (receipt.error && row?.dynamic) this.#change({ details: { ...this.#state.details, folder: { resolving: false, error: receipt.error } } });
      if (receipt.status === "resolution_changed") { this.#change({ resolutionChanged: true }); return null; }
      if (receipt.status === "missing_folder") {
        const error = dynamicError(receipt.error);
        if (error?.kind === "missing_folder" && error.plan.creatable && target.favorite_id) this.#missing.set("folder", {
          plan: error.plan, args: { id: target.favorite_id, intent, capture: this.context, expected: error.plan.resolved.target, mode: mode ?? defaultMode },
        });
        this.#change({ refusal: receipt.error ?? null, error: receipt.error?.reason ?? "Folder is missing", failedRowId: row?.id }); return null;
      }
      this.#openIntent = undefined;
      return this.#alive && !abort.signal.aborted ? receipt : null;
    } catch (error) {
      if (!this.#alive || abort.signal.aborted) return null;
      if (row?.dynamic && error instanceof CoreError) this.#change({ details: { ...this.#state.details, folder: { resolving: false, error: error.api } } });
      const stale = aliasError(error);
      if (stale?.kind === "stale_resolution" && this.#state.page && this.#state.text === text) {
        const current = stale.current;
        this.#read += 1;
        this.#change({ text: stale.text, loading: false, aliasChanged: true, page: { ...this.#state.page, text: stale.text, entry: { kind: "alias", outcome: current } } });
        // A retry is another deliberate activation of the freshly displayed identity.
        this.#retry = current.kind === "resolved" ? { mode: mode ?? defaultMode,
          destination: destination?.target ? { target: current.resolution.target } : { path: current.resolution.text }, alias: current.resolution } : null;
      }
      if (!(error instanceof DOMException && error.name === "AbortError"))
        this.#change({ error: stale ? aliasErrorText(stale) : error instanceof Error ? error.message : String(error), refusal: error instanceof CoreError ? error.api : null, failedRowId: row?.id });
      return null;
    } finally {
      this.#opening = null;
      this.#change({ opening: false });
    }
  }

  /** Open the selected pair. A synchronous refusal keeps the picker, query and selection. */
  async activatePair(options?: PairOptions): Promise<PairOpenResult | null> {
    const pair = this.selectedPair();
    if (!pair || this.#state.creationPrompt || this.#state.opening || this.#state.loading) return null;
    const left = detailDestination(this.#state.details?.left)?.target ?? (!pair.left.dynamic ? pair.left.target : null);
    const right = detailDestination(this.#state.details?.right)?.target ?? (!pair.right.dynamic ? pair.right.target : null);
    const displayed = !!detailDestination(this.#state.details?.left) || !!detailDestination(this.#state.details?.right);
    if (displayed && (!left || !right)) { this.#change({ error: "Show both targets before opening this pair." }); return null; }
    const expected: DynamicPairExpectation | undefined = displayed && left && right ? { left, right } : undefined;
    // Activation owns subsequent detail publication; keep displayed expectations.
    for (const preview of this.#previews.values()) preview.retire();
    const intent = pair.left.dynamic || pair.right.dynamic ? "favorite-pair-" + crypto.randomUUID() : undefined;
    const pairOptions = options ?? { mode: "new_tabs", swap: false };
    return this.#place(signal => openPair(pair.id, this.context, pairOptions, expected, intent ? signal : undefined, intent), { pairId: pair.id, intent, pairOptions, describe: error => pairFailureText(error, pair) });
  }
  /** Ask first when more entries are eligible than one activation opens. */
  askGroupTruncation(group: { id: string; name: string; eligible: number }): void {
    this.#change({ truncation: { groupId: group.id, name: group.name, eligible: group.eligible, limit: GROUP_TAB_LIMIT }, error: null, refusal: null });
  }
  cancelGroupTruncation(): void { this.#change({ truncation: null }); }
  async activateGroup(groupId: string, acceptTruncation: boolean): Promise<GroupOpenResult | null> {
    if (this.#state.opening || this.#state.loading) return null;
    return this.#place(signal => openGroup(groupId, this.context, acceptTruncation, {
      signal,
      explicit: !!this.#state.page?.rows.some(row => row.dynamic) || !!this.#state.page?.pairs?.some(pair => pair.left.dynamic || pair.right.dynamic),
      onIntent: intent => { this.#openIntent = intent; this.#change({ placeIntent: intent, canCancelOpening: true }); },
      onProgress: progress => this.#change({ placeProgress: progress }),
    }), { groupId });
  }
  async #place<T>(run: (signal: AbortSignal) => Promise<T>, own: { pairId?: string; groupId?: string; intent?: string; pairOptions?: PairOptions; describe?: (error: unknown) => string }): Promise<T | null> {
    this.#retireActivation(); this.#openIntent = own.intent;
    const abort = new AbortController(); this.#opening = abort;
    this.#change({ opening: true, openingPlace: true, canCancelOpening: !!own.intent, placeIntent: own.intent, placeProgress: undefined, truncation: null, error: null, refusal: null, progress: null, failedPair: null, groupFailure: null });
    try {
      const receipt = await run(abort.signal);
      this.#openIntent = undefined;
      return this.#alive && !abort.signal.aborted ? receipt : null;
    } catch (error) {
      if (!this.#alive || abort.signal.aborted) return null;
      if (error instanceof CoreError && typeof error.api.kind === "object" && "PairSideInvalid" in error.api.kind) {
        const details = { ...this.#state.details };
        for (const failure of error.api.kind.PairSideInvalid.dynamic_errors ?? []) {
          details[failure.side] = { resolving: false, error: { ...error.api, kind: { DynamicTarget: { error: failure.error } } } };
          if (failure.error.kind === "missing_folder" && failure.error.plan.creatable && own.pairId && own.intent) this.#missing.set(failure.side, {
            plan: failure.error.plan, args: { id: own.pairId, intent: own.intent, capture: this.context, expected: failure.error.plan.resolved.target,
              side: failure.side, mode: "current", ...(own.pairOptions ? { pair_mode: own.pairOptions.mode, swap: own.pairOptions.swap } : {}) },
          });
        }
        this.#change({ details });
      }
      const changed = error instanceof CoreError && typeof error.api.kind === "object" && "PairResolutionChanged" in error.api.kind ? error.api.kind.PairResolutionChanged.resolutions : null;
      if (changed) {
        const details = { ...this.#state.details };
        for (const side of ["left", "right"] as const) if (changed[side]) details[side] = { resolving: false, resolution: changed[side]! };
        this.#change({ details, resolutionChanged: true }); return null;
      }
      const limit = groupExceedsLimit(error);
      if (limit && own.groupId) {
        const group = this.#state.page?.groups?.find(group => group.id === own.groupId);
        this.#change({ truncation: { groupId: own.groupId, name: group?.name ?? own.groupId, ...limit } });
      } else this.#change({ error: own.describe?.(error) ?? (error instanceof Error ? error.message : String(error)),
        refusal: error instanceof CoreError ? error.api : null, failedPair: own.pairId ?? null,
        groupFailure: own.groupId ? errorKind(error, "GroupNothingOpened") as GroupNothingOpened | null : null });
      return null;
    } finally {
      this.#opening = null;
      this.#change({ opening: false, openingPlace: false });
    }
  }

  async activateSlot(slot: number): Promise<FolderOpenResult | null> {
    const key = this.#state.page?.quick_keys.find(key => key.slot === slot);
    return key ? this.activate("current", { favorite_id: key.id }) : null;
  }
  async retry(): Promise<FolderOpenResult | null> {
    return this.#retry ? this.activate(this.#retry.mode, this.#retry.destination, this.#retry.existingTab, this.#retry.alias) : null;
  }
  /** Forget (or never suggest) a learned row. A refresh that loses the row leaves
   *  nothing selected, so Enter stays inert until the user selects again. */
  async forgetSuggestion(row: FolderSearchRow, exclude: boolean): Promise<ForgetSuggestionOutcome> {
    const result = await execute("folders.forget_suggestion", { path: row.target, exclude });
    if (!result || !("ForgetSuggestion" in result)) throw new Error("expected a Forget suggestion outcome");
    await this.refresh();
    return result.ForgetSuggestion;
  }
  /** Answers the status to show when core deleted the saved list; files it
   *  kept are reported as an error. */
  async clearRecent(): Promise<string | null> {
    try {
      const result = await execute("folders.recent_clear");
      await this.refresh();
      const transition = result && typeof result === "object" && "RecentFoldersCleared" in result ? result.RecentFoldersCleared : null;
      if (transition?.kind === "remaining") { this.#change({ error: recentFoldersMessage(transition) }); return null; }
      return recentFoldersMessage(transition);
    }
    catch (error) { this.#change({ error: error instanceof Error ? error.message : String(error) }); return null; }
  }
}
