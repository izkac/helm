import { query } from "../api";
import type { FolderPickerBindings, TransferOperation } from "../generated/api";
import { chordFromEvent, type KeyEventLike } from "../keys/chord";

export async function loadPickerBindings(): Promise<FolderPickerBindings> {
  const result = await query("FolderPickerBindings");
  if (!("FolderPickerBindings" in result)) throw new Error("Expected folder-picker shortcuts");
  return result.FolderPickerBindings;
}

/** Match only the canonical sequences supplied by core; no binding policy lives here. */
export class PickerTransferKeys {
  #pending: string[] = [];
  #metadata = "";

  feed(event: KeyEventLike, bindings?: FolderPickerBindings): { consumed: boolean; operation?: TransferOperation; showTarget?: boolean } {
    const metadata = JSON.stringify([bindings?.copy_here, bindings?.move_here, bindings?.show_target]);
    if (metadata !== this.#metadata) { this.#metadata = metadata; this.#pending = []; }
    const reloadKey = event.key === "F5" || event.key === "F6";
    if (event.metaKey) return { consumed: reloadKey };
    const chord = chordFromEvent(event);
    if (!chord) return { consumed: false };
    const hadPending = this.#pending.length > 0;
    const sequence = [...this.#pending, chord];
    this.#pending = [];
    for (const [operation, binding] of [["Copy", bindings?.copy_here], ["Move", bindings?.move_here], ["Show", bindings?.show_target]] as const) {
      if (!binding) continue;
      const keys = binding.split(",").map(key => key.trim());
      if (!sequence.every((key, index) => keys[index] === key)) continue;
      if (sequence.length === keys.length) return operation === "Show" ? { consumed: true, showTarget: true } : { consumed: true, operation };
      this.#pending = sequence;
      return { consumed: true };
    }
    return { consumed: reloadKey || hadPending };
  }

  reset() { this.#pending = []; }
}
