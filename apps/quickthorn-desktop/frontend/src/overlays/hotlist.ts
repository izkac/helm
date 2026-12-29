import { query } from "../api";
import { coreCommands, execute } from "../coreCommandGateway";
import { CoreError } from "../coreError";
import { isHotlistGoArgs } from "./hotlistArgs";
import type {
  ApiError, CapturedFolderPane, FavoriteTarget, FolderOpenArgs, FolderOpenContext, FolderOpenMode, FolderOpenResult,
  FolderQuickMenu, FolderQuickMenuRow, HotlistEntry, HotlistGoArgs, HotlistWindow, PaneSide,
} from "../generated/api";

/**
 * True when a resolved command id must open the hotlist picker instead of
 * Execute (chord bindings omit the entry name). Lives outside `keys/` so the
 * chord-purity guard stays honest — naming `hotlist.*` there would be a
 * keymap decision.
 */
export function requiresHotlistPicker(id: string, args: unknown = null): boolean {
  return id === "hotlist.go" && isHotlistGoArgs(args) && (args === null || (args.id == null && args.name == null));
}
/** Binding metadata is authoritative; classify an explicit saved favorite activation. */
export function targetedFavoriteArgs(id: string, args: unknown): HotlistGoArgs | undefined {
  return id === "hotlist.go" && isHotlistGoArgs(args) && (args?.id != null || args?.name != null) ? args : undefined;
}

export async function captureFolderContext(pane?: PaneSide): Promise<FolderOpenContext> {
  return coreCommands.capture(async () => {
    const result = await query({ FolderContext: { pane } });
    if (!("FolderContext" in result)) throw new Error("expected a FolderContext result");
    return result.FolderContext;
  });
}

export async function loadHotlistWindow(offset = 0, revision?: string): Promise<HotlistWindow> {
  const result = await query({ Hotlist: { offset, len: 50, expected_revision: revision } });
  if (!("Hotlist" in result)) {
    throw new Error(`expected a Hotlist result, got ${Object.keys(result)[0]}`);
  }
  return result.Hotlist;
}

/** Compatibility for the existing bounded picker and native smoke harness. */
export async function loadHotlist(): Promise<HotlistEntry[]> {
  return (await loadHotlistWindow()).entries;
}

export async function addCurrentToHotlist(source: CapturedFolderPane): Promise<HotlistEntry[]> {
  await execute("hotlist.add", { source });
  return loadHotlist();
}

/** Wait for acceptance; a remote listing can still fail after this receipt. */
export async function waitForFolderOpen(
  initial: FolderOpenResult,
  signal?: AbortSignal,
  onProgress?: (result: FolderOpenResult) => void,
  dynamicOutcomes = false,
): Promise<FolderOpenResult> {
  let result = initial;
  let cancellation: Promise<unknown> | undefined;
  const cancel = () => {
    cancellation ??= execute("folders.cancel", { intent: initial.intent });
    void cancellation.catch(() => {}); // Observed below when cancellation is requested.
  };
  signal?.addEventListener("abort", cancel, { once: true });
  try {
    for (;;) {
      if (signal?.aborted) {
        cancel();
        await cancellation;
        throw new DOMException("Folder opening cancelled", "AbortError");
      }
      onProgress?.(result);
      if (result.relocation) return result;
      if (dynamicOutcomes && (result.status === "resolution_changed" || result.status === "missing_folder")) return result;
      if (result.error) throw new CoreError(result.error);
      if (["opened", "unchanged", "switched"].includes(result.status)) return result;
      if (result.status !== "pending") throw new Error(`Folder opening ${result.status}`);
      await new Promise<void>((resolve) => {
        const finish = () => { clearTimeout(timer); signal?.removeEventListener("abort", finish); resolve(); };
        const timer = setTimeout(finish, 20);
        signal?.addEventListener("abort", finish, { once: true });
      });
      if (signal?.aborted) continue;
      const response = await query({ FolderOpen: { intent: initial.intent } });
      if (!("FolderOpen" in response)) throw new Error("expected a FolderOpen result");
      result = response.FolderOpen;
    }
  } finally {
    signal?.removeEventListener("abort", cancel);
  }
}

export async function openFolder(
  args: FolderOpenArgs,
  signal?: AbortSignal,
  onProgress?: (result: FolderOpenResult) => void,
  dynamicOutcomes = false,
): Promise<FolderOpenResult> {
  if (signal?.aborted) throw new DOMException("Folder opening cancelled", "AbortError");
  const cancel = () => { void execute("folders.cancel", { intent: args.intent }).catch(() => {}); };
  signal?.addEventListener("abort", cancel, { once: true });
  try {
    const response = await execute("folders.open", { ...args });
    if (signal?.aborted) { await execute("folders.cancel", { intent: args.intent }); throw new DOMException("Folder opening cancelled", "AbortError"); }
    if (!response || !("FolderOpen" in response)) throw new Error("expected a FolderOpen result");
    return await waitForFolderOpen(response.FolderOpen, signal, onProgress, dynamicOutcomes);
  } catch (error) {
    if (signal?.aborted) { await execute("folders.cancel", { intent: args.intent }).catch(() => {}); throw new DOMException("Folder opening cancelled", "AbortError"); }
    throw error;
  } finally { signal?.removeEventListener("abort", cancel); }
}

export async function goToHotlistEntry(
  id: string, context: FolderOpenContext, signal?: AbortSignal,
): Promise<FolderOpenResult> {
  if (signal?.aborted) throw new DOMException("Folder opening cancelled", "AbortError");
  const response = await execute("hotlist.go", { id, context });
  if (!response || !("FolderOpen" in response)) throw new Error("expected a FolderOpen result");
  return waitForFolderOpen(response.FolderOpen, signal);
}

/** Showing a project file is ordinary navigation; Execute acceptance alone is not arrival. */
export async function showProjectPlacesFile(context: CapturedFolderPane, signal?: AbortSignal): Promise<FolderOpenResult> {
  if (signal?.aborted) throw new DOMException("Folder opening cancelled", "AbortError");
  const response = await execute("hotlist.project_show_file", { context });
  if (!response || !("FolderOpen" in response)) throw new Error("expected a FolderOpen result");
  return waitForFolderOpen(response.FolderOpen, signal);
}

/** Keep the highlight index inside `[0, count)` (or `0` when empty). */
export function clampHotlistIndex(index: number, count: number): number {
  if (count <= 0) return 0;
  if (index < 0) return 0;
  if (index >= count) return count - 1;
  return index;
}

export interface FolderQuickMenuState {
  model: FolderQuickMenu | null;
  loading: boolean;
  opening: boolean;
  error: string | null;
  refusal: ApiError | null;
  progress: FolderOpenResult | null;
  favoriteId: string | null;
}
type QuickMenuDestination = { id: string } | { project: string } | { target: FavoriteTarget; source: FolderQuickMenuRow["source"] };

/** One snapshot per opening keeps rows stable under the pointer, including Project invalidations.
 * Activation re-resolves IDs in core, so removed Project places refuse instead of using old targets. */
export class FolderQuickMenuController {
  #state: FolderQuickMenuState = { model: null, loading: true, opening: false, error: null, refusal: null, progress: null, favoriteId: null };
  #current: FavoriteTarget | null = null;
  #alive = true;
  #opening: AbortController | null = null;
  #retry: { destination: QuickMenuDestination; mode: FolderOpenMode } | null = null;
  constructor(readonly context: FolderOpenContext, private readonly publish: (state: FolderQuickMenuState) => void) {}
  snapshot(): FolderQuickMenuState { return this.#state; }
  get activationMode(): FolderOpenMode { return this.#retry?.mode ?? "current"; }
  #change(patch: Partial<FolderQuickMenuState>): void {
    if (!this.#alive) return;
    this.#state = { ...this.#state, ...patch }; this.publish(this.#state);
  }
  async load(): Promise<void> {
    try {
      const model = await coreCommands.capture(async () => {
        const result = await query({ FolderQuickMenu: { context: this.context } });
        if (!("FolderQuickMenu" in result)) throw new Error("expected a FolderQuickMenu result");
        // Cached typed identity only, optional for virtual/unsaved remote routes.
        try {
          const current = await query({ FolderFavoriteDraft: { source: this.context.source } });
          if ("FolderFavoriteDraft" in current) this.#current = current.FolderFavoriteDraft.target ?? null;
        } catch { /* A route without a durable target has no current annotation. */ }
        return result.FolderQuickMenu;
      });
      this.#change({ model, loading: false });
    } catch (error) { this.#change({ loading: false, error: error instanceof Error ? error.message : String(error), refusal: error instanceof CoreError ? error.api : null }); }
  }
  isCurrent(row: FolderQuickMenuRow): boolean {
    const target = this.#current, other = row.target;
    if (!target || target.kind !== other.kind) return false;
    if (target.kind === "saved_connection" && other.kind === "saved_connection")
      return target.connection_id === other.connection_id && target.relative_path === other.relative_path;
    if (target.kind === "local" && other.kind === "local")
      return target.segments.length === other.segments.length && target.segments.every((segment, index) => {
        const next = other.segments[index]!;
        return segment.kind === "text" && next.kind === "text" ? segment.value === next.value
          : segment.kind === "native" && next.kind === "native" && segment.encoding === next.encoding && segment.hex === next.hex;
      });
    return false;
  }
  async activate(row: FolderQuickMenuRow, mode: FolderOpenMode = "current"): Promise<FolderOpenResult | null> {
    return this.#open(row.favorite_id ? { id: row.favorite_id } : row.project ? { project: row.id } : { target: row.target, source: row.source }, mode);
  }
  async activateSlot(slot: number): Promise<FolderOpenResult | null> {
    const key = this.#state.model?.quick_keys.find(key => key.slot === slot);
    return key ? this.#open({ id: key.id }, "current") : null;
  }
  async #open(destination: QuickMenuDestination, mode: FolderOpenMode): Promise<FolderOpenResult | null> {
    if (!this.#alive || this.#state.loading || this.#state.opening) return null;
    const abort = new AbortController(); this.#opening = abort;
    this.#retry = { destination, mode };
    this.#change({ opening: true, error: null, refusal: null, progress: null, favoriteId: "id" in destination ? destination.id : null });
    try {
      let result: FolderOpenResult;
      if ("id" in destination) {
        const response = await execute("hotlist.go", { id: destination.id, context: this.context, mode });
        if (!response || !("FolderOpen" in response)) throw new Error("expected a FolderOpen result");
        result = await waitForFolderOpen(response.FolderOpen, abort.signal, progress => this.#change({ progress }));
      } else result = await openFolder({ intent: `quick-menu-${crypto.randomUUID()}`, context: this.context,
        destination: "project" in destination ? { ...destination, context: this.context } : destination, mode }, abort.signal, progress => this.#change({ progress }));
      if (result.relocation) this.#change({ error: result.error?.reason ?? "Folder could not be opened", refusal: result.error ?? null });
      return this.#alive && !abort.signal.aborted ? result : null;
    } catch (error) {
      if (!(error instanceof DOMException && error.name === "AbortError"))
        this.#change({ error: error instanceof Error ? error.message : String(error), refusal: error instanceof CoreError ? error.api : null });
      return null;
    } finally { this.#opening = null; this.#change({ opening: false }); }
  }
  async retry(): Promise<FolderOpenResult | null> { return this.#retry ? this.#open(this.#retry.destination, this.#retry.mode) : null; }
  dispose(): void { this.#alive = false; this.#opening?.abort(); }
}
