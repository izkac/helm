import { transportDraft } from "./savedLocationDrafts";
import type { DroppedFavoriteDraft, FavoriteMutationResult, Query, QueryResult } from "../generated/api";
import type { FavoriteSourceHandoff } from "../panel/favoriteDropTransfer";
import type { NetworkLocationDraft } from "./addNetworkLocation";

export interface DroppedFavoriteState {
  intent: string;
  phase: "inspecting" | "ready" | "saved" | "guidance" | "existing";
  pending: boolean;
  draft: DroppedFavoriteDraft | null;
  saving: boolean;
  error: string | null;
  feedback: FavoriteMutationResult | null;
  existingId: string | null;
  connectionOpen: boolean;
}
interface Dependencies {
  query: (query: Query) => Promise<QueryResult>;
  execute: (id: string, args?: Record<string, unknown>) => Promise<QueryResult | null>;
  changed: (state: DroppedFavoriteState | null) => void;
  canPresent?: () => boolean;
  message?: (message: string) => void;
}
interface Owner {
  intent: string;
  handoff: FavoriteSourceHandoff;
  timer: ReturnType<typeof setTimeout>;
  sourceReleased: boolean;
  token?: number;
  revision?: string;
  savedConnectionId?: string;
  connectionSaved: boolean;
}
const GUIDANCE = "Drop on a favorite to copy, or drop a single folder on Favorites to save it.";
const message = (error: unknown) => error instanceof Error ? error.message : String(error);

/** A UI owner, independent of drag feedback and the serialized command queue. */
export class DroppedFavoriteOffer {
  state: DroppedFavoriteState | null = null;
  #owner: Owner | null = null;
  #disposed = false;
  constructor(private readonly deps: Dependencies) {}
  #set(patch: Partial<DroppedFavoriteState>): void {
    if (this.state) { this.state = {...this.state, ...patch}; this.deps.changed(this.state); }
  }
  async open(handoff: FavoriteSourceHandoff): Promise<boolean> {
    if (this.#disposed || this.#owner) return false;
    const owner: Owner = {intent: crypto.randomUUID(), handoff, sourceReleased: false, connectionSaved: false,
      timer: setTimeout(() => { if (this.#owner === owner) this.#set({pending: true}); }, 500)};
    this.#owner = owner;
    this.state = {intent: owner.intent, phase: "inspecting", pending: false, draft: null, saving: false, error: null,
      feedback: null, existingId: null, connectionOpen: false};
    this.deps.changed(this.state);
    // Provider metadata must never hold CoreCommandGateway's command queue.
    void this.#prepare(owner);
    return true; // Ownership accepted, not persisted.
  }
  async #prepare(owner: Owner): Promise<void> {
    try {
      const source = owner.handoff.source;
      const result = await this.deps.query({PrepareDroppedFavorite: {intent: owner.intent,
        source: source.kind === "external" ? {...source, paths: [...source.paths]} : source}});
      if (typeof result === "string" || !("DroppedFavoriteDraft" in result)) throw new Error("This location cannot be saved.");
      clearTimeout(owner.timer);
      const draft = result.DroppedFavoriteDraft;
      if (this.#owner !== owner) { this.#releaseToken(draft.token); return; }
      owner.token = draft.token;
      this.#releaseSource(owner);
      if (!this.#canPresent(owner)) return;
      if (draft.saved_id) {
        this.#releaseDraft(owner); this.#set({phase: "existing", draft, pending: false, existingId: draft.saved_id}); return;
      }
      this.#set({draft, pending: false});
      let error: string | null = null;
      try { await this.#refreshRevision(owner); } catch (failure) { error = message(failure); }
      if (this.#canPresent(owner)) this.#set({phase: "ready", error});
    } catch (error) {
      if (this.#canPresent(owner)) this.#set({phase: "guidance", pending: false, error: message(error) + " " + GUIDANCE});
    } finally { clearTimeout(owner.timer); this.#releaseSource(owner); }
  }
  #canPresent(owner: Owner): boolean {
    if (this.#owner !== owner) return false;
    if (this.deps.canPresent?.() !== false) return true;
    this.dismiss(owner.intent);
    this.deps.message?.("Close the open dialog and drop the folder on Favorites again to save it.");
    return false;
  }
  #releaseSource(owner: Owner): void {
    if (owner.sourceReleased) return;
    owner.sourceReleased = true;
    void owner.handoff.release().catch(() => {});
  }
  #releaseToken(token: number): void { void this.deps.query({ReleaseDroppedFavorite: {token}}).catch(() => {}); }
  #releaseDraft(owner: Owner): void {
    if (owner.token !== undefined) { const token = owner.token; owner.token = undefined; this.#releaseToken(token); }
  }
  dismiss(intent?: string): void {
    if (intent !== undefined && this.#owner?.intent !== intent) return;
    const owner = this.#owner;
    this.#owner = null; this.state = null; this.deps.changed(null);
    if (!owner) return;
    clearTimeout(owner.timer);
    // Caller-known intent lets cancellation reach core even while Prepare is blocked.
    void this.deps.query({CancelDroppedFavorite: {intent: owner.intent}}).catch(() => {});
    this.#releaseSource(owner); this.#releaseDraft(owner);
  }
  dispose(): void { this.#disposed = true; this.dismiss(); }
  async #refreshRevision(owner: Owner): Promise<void> {
    const result = await this.deps.query({Hotlist: {offset: 0, len: 1}});
    if (typeof result === "string" || !("Hotlist" in result)) throw new Error("Could not read favorites. Try Save again.");
    if (!result.Hotlist.mutations_available) throw new Error(result.Hotlist.diagnostic ?? "Favorites cannot be changed. Reload favorites and try again.");
    if (this.#owner === owner) owner.revision = result.Hotlist.revision;
  }
  async save(): Promise<void> {
    const owner = this.#owner, state = this.state;
    if (!owner || state?.phase !== "ready" || state.saving || owner.token === undefined) return;
    if (!state.draft?.target && !owner.savedConnectionId) {
      if (!owner.connectionSaved) this.#set({connectionOpen: true, error: null});
      return;
    }
    this.#set({saving: true, error: null});
    try {
      if (!owner.revision) await this.#refreshRevision(owner);
      if (this.#owner !== owner) return;
      const result = await this.deps.execute("hotlist.add", {dropped_folder: owner.token, expected_revision: owner.revision,
        ...(owner.savedConnectionId ? {saved_connection_id: owner.savedConnectionId} : {})});
      if (!result || typeof result === "string" || !("FavoriteMutation" in result)) throw new Error("The favorite was not saved. Try Save again.");
      if (this.#owner !== owner) return;
      const receipt = result.FavoriteMutation;
      this.#releaseDraft(owner);
      if (!receipt.changed) this.#set({phase: "existing", existingId: receipt.record_id ?? null, feedback: null});
      else this.#set({phase: "saved", feedback: receipt});
    } catch (error) {
      if (this.#owner !== owner) return;
      const prefix = owner.connectionSaved ? "Connection saved; favorite not saved. " : "Favorite not saved. ";
      this.#set({error: prefix + message(error) + " Review and try Save again."});
      // Refresh the optimistic revision, retaining the independently classified
      // folder token. Retry is explicit and never inspects metadata again.
      owner.revision = undefined;
      try { await this.#refreshRevision(owner); }
      catch (refreshError) { if (this.#owner === owner) this.#set({error: prefix + message(error) + " " + message(refreshError)}); }
    } finally { if (this.#owner === owner) this.#set({saving: false}); }
  }
  cancelConnection(intent: string): void {
    if (this.#owner?.intent === intent) this.#set({connectionOpen: false});
  }
  async connectionSaved(id: string | null, intent: string): Promise<void> {
    const owner = this.#owner;
    if (!owner || owner.intent !== intent || !this.state?.connectionOpen) return;
    owner.connectionSaved = true;
    owner.savedConnectionId = id ?? undefined;
    this.#set({connectionOpen: false});
    if (!id) { this.#set({error: "Connection saved; favorite not saved. Open Manage favorites to choose the saved connection."}); return; }
    await this.save();
  }
  async undo(): Promise<void> {
    const owner = this.#owner, receipt = this.state?.feedback;
    if (!owner || !receipt?.undo_token || this.state?.saving) return;
    this.#set({saving: true, error: null});
    try {
      await this.deps.execute("hotlist.undo", {expected_revision: receipt.revision, mutation: {kind: "undo", token: receipt.undo_token}});
      if (this.#owner === owner) this.dismiss();
    } catch (error) { if (this.#owner === owner) this.#set({saving: false, error: message(error)}); }
  }
}
export function droppedConnectionDraft(draft: DroppedFavoriteDraft): NetworkLocationDraft {
  const remote = draft.connection!;
  return remote.kind !== "smb"
    ? {type: remote.kind, ...transportDraft(remote), intent: "save", nickname: remote.host, host: remote.host, port: remote.port ?? 22,
      username: remote.username ?? "", remote_root: remote.remote_root ?? "/", auto_reconnect: false}
    : {type: "smb", intent: "save", nickname: remote.host, host: remote.host, share: remote.share ?? "", auto_reconnect: false};
}
