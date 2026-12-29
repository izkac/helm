import type { FileSource, FolderTransferDestination, PaneSide, RecordedTransferSource, TransferOperation } from "../generated/api";
import { destinationRefusal, pickerDestination } from "../overlays/pickerTransfer";
import type { TransferQuery, TransferRequests } from "../transferRequest";
import type { FavoriteDropTarget } from "./favoriteDropTargets";
import type { NativeDragEvent } from "./nativeDrag";
import type { PointerFavoriteHover } from "./pointerDrag";

/** The folder-save route owns this capture only when it accepts the handoff.
 * Closing drag UI has no bearing on its lifetime. release is idempotent. */
export interface FavoriteSourceHandoff {
  source: Extract<RecordedTransferSource, {kind: "retained" | "external"}>;
  pane: PaneSide | null;
  operation: TransferOperation;
  /** Release once DroppedFavoriteDraft owns its independent path/token, or on
   * refusal/cancellation/late reply. Keep that draft token for Add retries. */
  release: () => Promise<void>;
}
interface Dependencies {
  capture: (source: FileSource) => Promise<number>;
  claim: (id: number) => Promise<number>;
  cancel: (id: number) => Promise<void>;
  finish: (id: number, accepted: boolean) => Promise<void>;
  menu: { destination: (id: string) => FolderTransferDestination | null; refusal: (id: string) => string };
  requests: TransferRequests;
  query: TransferQuery;
  message: (message: string) => void;
  /** A registered follow-on supplies the ordinary favorite-save offer. */
  controlDrop?: (source: FavoriteSourceHandoff) => Promise<boolean>;
}
type PointerCapture = { result: Promise<{id: number} | {error: unknown}> };
type Source = { source: RecordedTransferSource; pane: PaneSide | null; operation: TransferOperation };

/** Owns only captures awaiting a drop/request handoff, never a request's owner. */
export class FavoriteDropTransfers {
  #pointers = new Map<number, PointerCapture>();
  #disposed = false;
  constructor(private readonly deps: Dependencies) {}

  capturePointer(source: FileSource, gesture: number): void {
    this.cancelPointer(gesture);
    this.#pointers.set(gesture, {result: this.deps.capture(source).then(id => ({id}), error => ({error}))});
  }
  cancelPointer(gesture: number): void {
    const pending = this.#pointers.get(gesture);
    this.#pointers.delete(gesture);
    if (pending) void pending.result.then(result => {
      if ("id" in result) return this.deps.cancel(result.id);
    }).catch(error => this.deps.message(String(error)));
  }
  dispose(): void {
    this.#disposed = true;
    for (const gesture of this.#pointers.keys()) this.cancelPointer(gesture);
  }
  nativeDrop(event: NativeDragEvent, target: FavoriteDropTarget): Promise<void> {
    // Snapshot before NativeDragController's synchronous favoriteEnd clears UI.
    const destination = target.kind === "favorite" ? this.deps.menu.destination(target.id) : null;
    const reason = target.kind === "favorite" ? this.deps.menu.refusal(target.id) : "Drop on a favorite to copy, or drop a single folder on Favorites to save it.";
    return this.#drop(target, destination, reason, async () => {
      if (event.recorded) {
        const capture = await this.deps.claim(event.id);
        return {source: {kind: "retained", capture}, pane: event.sourcePane,
          operation: event.shift && !event.ctrl ? "Move" : "Copy"};
      }
      if (!event.paths?.length) throw new Error("The drop contains no supported file paths. Drag the files again.");
      return {source: {kind: "external", paths: [...event.paths]}, pane: null, operation: "Copy"};
    }, accepted => this.deps.finish(event.id, accepted));
  }
  pointerDrop(hover: PointerFavoriteHover): Promise<void> {
    const target = hover.target;
    if (!target) { this.cancelPointer(hover.gesture); return Promise.resolve(); }
    const destination = target.kind === "favorite" ? this.deps.menu.destination(target.id) : null;
    const reason = target.kind === "favorite" ? this.deps.menu.refusal(target.id) : "Drop on a favorite to copy, or drop a single folder on Favorites to save it.";
    // Detach before the first await. Old pane cancellation and menu cleanup
    // cannot release this pointer drop's capture while it is being claimed.
    const pending = this.#pointers.get(hover.gesture);
    this.#pointers.delete(hover.gesture);
    return this.#drop(target, destination, reason, async () => {
      if (!pending) throw new Error("The recorded source expired. Drag the files again.");
      const result = await pending.result;
      if ("error" in result) throw result.error;
      if (this.#disposed) { await this.deps.cancel(result.id); throw new Error("The drag was cancelled."); }
      return {source: {kind: "retained", capture: await this.deps.claim(result.id)}, pane: hover.source.pane,
        operation: hover.shift && !hover.ctrl ? "Move" : "Copy"};
    }, undefined, async () => {
      if (pending) { const result = await pending.result; if ("id" in result) await this.deps.cancel(result.id); }
    });
  }

  async #drop(target: FavoriteDropTarget, initial: FolderTransferDestination | null, reason: string,
    acquire: () => Promise<Source>, finish?: (accepted: boolean) => Promise<void>, cancelUnclaimed?: () => Promise<void>): Promise<void> {
    let capture: number | undefined, requestOwns = false, acknowledged = false, acquired = false;
    const release = async () => {
      if (capture === undefined) return;
      const owned = capture; capture = undefined;
      await this.deps.query({ReleaseTransfer: {capture: owned}});
    };
    try {
      if (this.#disposed) throw new Error("The drag was cancelled.");
      if (target.kind === "menu") throw new Error(reason);
      if (target.kind === "favorite" && (!initial || destinationRefusal(initial))) throw new Error(reason);
      if (target.kind === "control" && !this.deps.controlDrop) throw new Error(reason);
      const input = await acquire(); acquired = true;
      if (input.source.kind === "retained") capture = input.source.capture;
      if (this.#disposed) throw new Error("The drag was cancelled.");
      if (target.kind === "control") {
        if (capture === undefined) {
          const result = await this.deps.query({PrepareRecordedTransfer: {source: input.source, operation: "Copy", destination: ""}});
          if (typeof result === "string" || !("TransferDraft" in result)) throw new Error("The drop source is unavailable.");
          capture = result.TransferDraft.capture;
        }
        await finish?.(true); acknowledged = true;
        requestOwns = await this.deps.controlDrop!({
          // External folder inspection needs its original native paths; a
          // retained external transfer deliberately has no listed folder kind.
          source: input.source.kind === "external" ? input.source : {kind: "retained", capture},
          pane: input.pane, operation: input.operation, release,
        });
        return;
      }
      const opened = await this.deps.requests.openRecorded(async query => {
        const destination = await pickerDestination(query, {kind: "favorite", id: target.id}, 0);
        const result = await query({PrepareRecordedTransfer: {source: input.source, operation: input.operation, destination}});
        if (typeof result === "string" || !("TransferDraft" in result)) throw new Error("The drop source is unavailable.");
        capture = result.TransferDraft.capture;
        // Finish before returning the prepared draft: openRecorded starts
        // provider validation only after this callback returns.
        await finish?.(true); acknowledged = true;
        requestOwns = true;
        return result;
      }, () => !this.#disposed, {cancelled: () => {}, accepted: () => {}});
      if (!opened && !requestOwns) throw new Error("Another transfer request is already opening or open.");
    } catch (error) { this.deps.message(error instanceof Error ? error.message : String(error)); }
    finally {
      if (!requestOwns) {
        await release().catch(error => this.deps.message(String(error)));
        if (!acquired) await cancelUnclaimed?.().catch(error => this.deps.message(String(error)));
      }
      if (!acknowledged) await finish?.(false).catch(error => this.deps.message(String(error)));
    }
  }
}
