import type { FileDestination, FileSource } from "../generated/api";
import type { CoreCommandGateway } from "../coreCommandGateway";
export interface NativeFiles { paths: string[]; cut: boolean }
export type NativeWrite = {Files: NativeFiles} | {Text: string};
export type NativeRead = {Offer: {lease: number; files: NativeFiles}} | {Consumed: {job: number}};
export interface ClipboardNative {
  write(payload: NativeWrite, offer?: number | null): Promise<void>;
  read(): Promise<NativeRead>;
  finish(lease: number, job: number | null): Promise<void>;
  /** Empty the clipboard, whichever application filled it. */
  clear(): Promise<void>;
  reconcile(): Promise<boolean>;
}
interface Dependencies {
  gateway: CoreCommandGateway;
  native: ClipboardNative;
  message: (text: string) => void;
  accepted: (job: number, cut: boolean) => void;
  /** Read core state after publication or native failure cleanup settles. */
  settled?: () => void;
}
/** Text exports: no native OS path is required, and none is offered. */
const TEXT_EXPORTS = ["file.copy_path", "file.copy_names"];
const CLEAR = "clipboard.clear";
export function isClipboardCommand(id: string): boolean {
  return [CLEAR, "file.clipboard_copy", "file.clipboard_cut", "file.clipboard_paste", ...TEXT_EXPORTS].includes(id);
}
/** Own only native action lifetime; storage and retries belong to core's queue. */
export class ClipboardController {
  #busy = false;
  constructor(private readonly deps: Dependencies) {}
  /** Whether another clipboard action is still finishing (Paste would refuse). */
  get busy(): boolean { return this.#busy; }
  async run(id: string, source: FileSource | null, destination: FileDestination | null): Promise<void> {
    if (this.#busy) { this.deps.message("A clipboard action is already pending."); return; }
    this.#busy = true;
    try {
      if (id === CLEAR) {
        await this.deps.native.clear();
        // Only now is a pending Cut really gone.
        await this.deps.gateway.execute(id);
        this.deps.message("Clipboard cleared.");
      } else if (id === "file.clipboard_paste") {
        if (destination === null) throw new Error("The destination is unavailable; select a directory and Paste again.");
        // The target is already captured. Native read must never enter the gateway.
        const read = await this.deps.native.read();
        if ("Consumed" in read) {
          this.deps.message(`This Cut already belongs to job ${read.Consumed.job}. Open Queue to review or explicitly resume it; Cut the remaining files again after a partial move.`);
          return;
        }
        let accepted: number | null = null;
        try {
          const result = await this.deps.gateway.dispatch({ImportFiles: {
            destination, sources: read.Offer.files.paths, intent: read.Offer.files.cut ? "Move" : "Copy", conflict: "Ask", error: "Continue",
          }});
          if (result === null || !("JobQueued" in result)) throw new Error("The import did not return a queued job.");
          accepted = result.JobQueued;
        } finally {
          await this.deps.native.finish(read.Offer.lease, accepted);
        }
        this.deps.accepted(accepted, read.Offer.files.cut);
        this.deps.message(`Queued ${read.Offer.files.cut ? "move" : "copy"} as job ${accepted}.`);
      } else {
        if (source === null || source.source_id === 0) throw new Error("The rendered file source is unavailable; wait for the pane and try again.");
        const native = !TEXT_EXPORTS.includes(id);
        // The COMMAND, not `Query::ExportFiles`. Both resolve the same chosen
        // set, but only the command stages the offer in core: a Cut makes its
        // rows pending (`file-interchange`'s "Pending cut is visible without
        // becoming selection state") and every other clipboard write replaces
        // whatever offer was there, which is what drops stale pending rows.
        // A capture that only *read* left both states inert in this shell.
        // `fallback_index` is the same optional row address the query carries,
        // so a context-menu Cut on a row that is not the cursor's addresses
        // that row. `require_native` is not sent: core derives it from the id,
        // the same split `TEXT_EXPORTS` makes here.
        const result = await this.deps.gateway.execute(id, {fallback_index: source.fallback_index});
        if (result === null || !("FileExport" in result)) throw new Error("The source capture was unavailable.");
        if (!native) {
          // Copy Names exports the exact captured `name`; Copy Path the
          // OS-accessible location. Neither is derived from the other.
          const text = id === "file.copy_names"
            ? result.FileExport.entries.map(entry=>entry.name)
            : result.FileExport.entries.map(entry=>entry.os_path ?? entry.path);
          await this.deps.native.write({Text:text.join("\n")});
        } else {
          const paths=result.FileExport.entries.map(entry=> {
            if (entry.os_path == null) throw new Error("These files have no native OS paths; copy them locally first.");
            return entry.os_path;
          });
          await this.deps.native.write({Files:{paths,cut:id === "file.clipboard_cut"}}, result.FileExport.cut_offer);
        }
        this.deps.message(id === "file.clipboard_cut" ? "Files cut. Paste to queue the move; no source has been removed." : "Copied to clipboard.");
      }
    } catch(error) {
      this.deps.message(error instanceof Error ? error.message : String(error));
    } finally {
      this.#busy=false;
      this.deps.settled?.();
    }
  }
}
