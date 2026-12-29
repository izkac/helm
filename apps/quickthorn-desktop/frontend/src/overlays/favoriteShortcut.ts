import { query } from "../api";
import { dispatch, rebindFavoriteShortcut } from "../coreCommandGateway";
import type { BindingPreview, BindingPreviewHost, CommandInfo } from "../generated/api";
import { chordFromEvent, type KeyEventLike } from "../keys/chord";
import { favoriteBindingId, favoriteBindings } from "./favoriteBindings";
import type { KeymapListCallbacks } from "./keymap";

export interface FavoriteShortcutState {
  id: string | null; name: string; bindings: readonly string[]; armed: boolean; busy: boolean;
  preview: BindingPreview | null; error: string | null; notice: string | null;
}
export function shortcutPreviewHost(platform = typeof navigator === "undefined" ? "" : navigator.platform): BindingPreviewHost | undefined {
  return /Win/i.test(platform) ? "windows" : /Mac/i.test(platform) ? "macos" : /Linux/i.test(platform) ? "linux" : undefined;
}
/** Capture transcribes one chord; only explicit confirmation writes through core. */
export class FavoriteShortcutController {
  #state: FavoriteShortcutState = { id: null, name: "", bindings: [], armed: false, busy: false, preview: null, error: null, notice: null };
  #generation = 0; #alive = true; #oldChord: string | undefined; #inputBindings: readonly string[] | undefined;
  constructor(private readonly publish: (state: FavoriteShortcutState) => void, private readonly written: () => void | Promise<void>, private readonly host = shortcutPreviewHost(), private readonly trackWrite?: KeymapListCallbacks["trackWrite"]) {}
  snapshot(): FavoriteShortcutState { return this.#state; }
  #current(generation: number, id: string | null): boolean { return this.#alive && generation === this.#generation && id === this.#state.id; }
  #change(patch: Partial<FavoriteShortcutState>): void { if (this.#alive) { this.#state = { ...this.#state, ...patch }; this.publish(this.#state); } }
  setTarget(id: string | null, name: string, bindings: readonly string[]): void {
    if (id !== this.#state.id) { this.#generation++; this.#oldChord = undefined; this.#inputBindings = bindings;
      this.#change({ id, name, bindings, armed: false, busy: false, preview: null, error: null, notice: null });
    } else { const changed = this.#inputBindings !== bindings; this.#inputBindings = bindings; this.#change({ name, ...(changed ? { bindings } : {}) }); }
  }
  dispose(): void { this.#alive = false; this.#generation++; }
  arm(oldChord?: string): void {
    if (!this.#state.id || this.#state.busy) return;
    this.#generation++; this.#oldChord = oldChord; this.#change({ armed: true, preview: null, error: null, notice: null });
  }
  cancel(): void { this.#generation++; this.#change({ armed: false, preview: null }); }
  async capture(event: KeyEventLike & { key: string }): Promise<void> {
    if (!this.#state.armed) return;
    if (event.key === "Escape") { this.cancel(); return; }
    const chord = chordFromEvent(event), id = this.#state.id;
    if (!chord || !id) return;
    const generation = ++this.#generation;
    this.#change({ armed: false, busy: true, error: null });
    try {
      const result = await query({ BindingPreview: { command: "hotlist.go", chord, args: { id }, host: this.host } });
      if (!this.#alive || generation !== this.#generation) return;
      if (!("BindingPreview" in result)) throw new Error("Expected a core shortcut preview.");
      this.#change({ preview: result.BindingPreview });
    } catch (error) { if (generation === this.#generation) this.#change({ error: String(error instanceof Error ? error.message : error) }); }
    finally { if (generation === this.#generation) this.#change({ busy: false }); }
  }
  async #refresh(id: string, generation: number): Promise<void> {
    await this.written();
    const result = await query({ Commands: { query: null } });
    if (!("Commands" in result)) throw new Error("Expected the live shortcut registry.");
    if (this.#current(generation, id)) this.#change({ bindings: this.#bindings(result.Commands, id) });
  }
  #bindings(commands: readonly CommandInfo[], id: string): string[] {
    const command = commands.find(command => command.id === "hotlist.go");
    return command ? favoriteBindings(command).filter(binding => favoriteBindingId(binding) === id).map(binding => binding.chord) : [];
  }
  confirm(): Promise<void> {
    const write = () => this.#confirm();
    return (this.trackWrite ? this.trackWrite(write)() : write()).catch(() => {});
  }
  async #confirm(): Promise<void> {
    const preview = this.#state.preview, id = this.#state.id, oldChord = this.#oldChord;
    if (!preview || !id || this.#state.busy) return;
    const generation = this.#generation, name = this.#state.name;
    this.#change({ busy: true, error: null });
    let accepted = false;
    try {
      const result = await rebindFavoriteShortcut(preview.chord, id, oldChord);
      accepted = true;
      if (result.resetError) throw new Error(result.resetError);
      if (this.#current(generation, id)) this.#change({ preview: null, notice: `Bound ${preview.chord} to ${name}.` });
    } catch (error) {
      if (this.#current(generation, id)) this.#change({ error: `${accepted ? `Bound ${preview.chord}; could not remove ${oldChord}. ` : ""}${error instanceof Error ? error.message : String(error)}`, ...(accepted ? { preview: null } : {}) });
      throw error;
    } finally {
      if (accepted) { try { await this.#refresh(id, generation); } catch (error) { if (this.#current(generation, id)) this.#change({ error: `Shortcut saved; live refresh failed: ${error instanceof Error ? error.message : String(error)}` }); } }
      if (this.#current(generation, id)) this.#change({ busy: false });
    }
  }
  remove(chord: string): Promise<void> {
    const write = () => this.#remove(chord);
    return (this.trackWrite ? this.trackWrite(write)() : write()).catch(() => {});
  }
  async #remove(chord: string): Promise<void> {
    const id = this.#state.id;
    if (this.#state.busy) return;
    this.cancel(); this.#change({ busy: true, error: null });
    const generation = this.#generation;
    try { await dispatch({ ResetKeymap: { chord } }); if (this.#current(generation, id)) this.#change({ notice: `Removed ${chord}; its lower layer is restored.` }); if (id) await this.#refresh(id, generation); else await this.written(); }
    catch (error) { if (this.#current(generation, id)) this.#change({ error: error instanceof Error ? error.message : String(error) }); throw error; }
    finally { if (this.#current(generation, id)) this.#change({ busy: false }); }
  }
}
