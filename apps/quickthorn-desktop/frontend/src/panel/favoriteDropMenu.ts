import type { FavoriteGroup, FolderTransferDestination, HotlistEntry } from "../generated/api";
import type { TransferQuery } from "../transferRequest";
import { destinationRefusal } from "../overlays/pickerTransfer";
import { FavoriteDropHover, favoriteEdge, type FavoriteDropTarget, type ShellDropTarget } from "./favoriteDropTargets";
import type { Rect, ViewportSize, SettingsPopoverBounds } from "../toolbar/settingsMenuGeometry";

export interface FavoriteDropRow {
  entry: HotlistEntry;
  destination: FolderTransferDestination | null;
  reason: string | null;
}
export interface FavoriteDropMenuSnapshot {
  open: boolean; loading: boolean; offset: number; total: number; revision?: string;
  rows: FavoriteDropRow[]; groups: FavoriteGroup[];
  hoveredId: string | null;
}
type FavoriteDropPage = Pick<FavoriteDropMenuSnapshot, "offset" | "total" | "revision" | "rows" | "groups">;
export function emptyFavoriteDropMenu(): FavoriteDropMenuSnapshot {
  return {open: false, loading: false, offset: 0, total: 0, rows: [], groups: [], hoveredId: null};
}
export function clampFavoriteDropMenu(trigger: Rect, viewport: ViewportSize): SettingsPopoverBounds {
  const width = Math.min(420, Math.max(0, viewport.width - 24));
  const maxHeight = Math.min(480, Math.max(0, viewport.height - 24));
  const left = Math.max(12, Math.min(trigger.left, viewport.width - width - 12));
  const top = Math.max(12, Math.min(trigger.bottom + 4, viewport.height - maxHeight - 12));
  return {left, top, width, maxHeight};
}

/** Shell-only preview over bounded, cache-only core queries. No navigation or jobs. */
export class FavoriteDropMenuController {
  state = emptyFavoriteDropMenu();
  #epoch = 0;
  #prepared: {epoch: number; page: Promise<FavoriteDropPage>} | null = null;
  #gesture: number | null = null;
  #target: FavoriteDropTarget | null = null;
  #move = false;
  #x = 0;
  #y = 0;
  #menu: HTMLElement | null = null;
  #scroller: HTMLElement | null = null;
  #edge: ReturnType<typeof setInterval> | undefined;
  #direction: -1 | 0 | 1 = 0;
  readonly #hover: FavoriteDropHover;
  constructor(private readonly deps: {
    query: TransferQuery;
    changed: (snapshot: FavoriteDropMenuSnapshot) => void;
    feedback: (message: string | null) => void;
    message: (message: string) => void;
    hitTest?: (x: number, y: number) => ShellDropTarget | null;
  }) {
    this.#hover = new FavoriteDropHover({open: () => {
      this.#publish({...emptyFavoriteDropMenu(), open: true});
      void this.#load(0);
    }, close: () => this.#close()});
  }
  #publish(snapshot: FavoriteDropMenuSnapshot): void { this.state = snapshot; this.deps.changed(snapshot); }
  hover(gesture: number, target: FavoriteDropTarget | null, move: boolean, x: number, y: number): void {
    if (this.#gesture !== gesture) { this.finish(); this.#gesture = gesture; }
    this.#target = target; this.#move = move; this.#x = x; this.#y = y;
    this.#hover.over(gesture, target);
    if (!this.state.open) {
      if (target?.kind === "control") this.#prepare();
      else this.#discardPrepared();
    }
    this.#markHovered();
    this.#feedback(); this.#updateEdge();
  }
  destination(id: string): FolderTransferDestination | null {
    const row = this.state.rows.find(row => row.entry.id === id);
    return this.state.open && !this.state.loading && row?.reason === null ? row.destination : null;
  }
  refusal(id: string): string {
    return this.state.rows.find(row => row.entry.id === id)?.reason ?? "The favorite changed. Hold over Favorites and choose it again.";
  }
  attach(menu: HTMLElement | null, scroller = menu): void { this.#menu = menu; this.#scroller = scroller; this.#updateEdge(); }
  #markHovered(): void {
    const hoveredId = this.#target?.kind === "favorite" ? this.#target.id : null;
    if (this.state.hoveredId !== hoveredId) this.#publish({...this.state, hoveredId});
  }
  #feedback(): void {
    const target = this.#target;
    if (target?.kind === "control") this.deps.feedback("Hold to open Favorites");
    else if (target?.kind === "favorite") {
      const row = this.state.rows.find(row => row.entry.id === target.id);
      this.deps.feedback(this.state.loading ? "Checking destination…" : row == null ? this.refusal(target.id) : row.reason
        ?? `${this.#move ? "Move" : "Copy"} to ${row.entry.name}…`);
    } else this.deps.feedback(null);
  }
  #stopEdge(): void { clearInterval(this.#edge); this.#edge = undefined; this.#direction = 0; }
  #updateEdge(): void {
    const direction = this.state.open && this.#menu != null && this.#target != null && this.#target.kind !== "control"
      ? favoriteEdge(this.#y, this.#menu.getBoundingClientRect()) : 0;
    if (direction === this.#direction) return;
    this.#stopEdge(); this.#direction = direction;
    if (direction !== 0) this.#edge = setInterval(() => this.#scroll(), 100);
  }
  #rehit(): void {
    if (!this.state.open || this.#gesture == null || this.deps.hitTest == null) return;
    const target = this.deps.hitTest(this.#x, this.#y);
    this.#target = target != null && target.kind !== "pane" ? target : null;
    this.#hover.over(this.#gesture, this.#target); this.#markHovered(); this.#feedback(); this.#updateEdge();
  }
  #scroll(): void {
    const menu = this.#scroller, direction = this.#direction;
    if (menu == null || direction === 0 || this.state.loading) return;
    const atEdge = direction > 0 ? menu.scrollTop + menu.clientHeight >= menu.scrollHeight - 1 : menu.scrollTop <= 0;
    if (atEdge) {
      const offset = this.state.offset + direction * 50;
      if (offset >= 0 && offset < this.state.total) void this.#load(offset, direction);
    } else {
      const height = menu.querySelector<HTMLElement>("[data-favorite-entry]")?.getBoundingClientRect().height || 56;
      menu.scrollTop = Math.max(0, Math.min(menu.scrollHeight - menu.clientHeight, menu.scrollTop + direction * height));
      this.#rehit();
    }
  }
  #prepare(): void {
    if (this.#prepared != null) return;
    const epoch = ++this.#epoch, page = this.#readPage(0);
    // Only the spring's load path may expose a preparation failure.
    void page.catch(() => {});
    this.#prepared = {epoch, page};
  }
  #discardPrepared(): void {
    if (this.#prepared == null) return;
    this.#epoch++; this.#prepared = null;
  }
  async #readPage(offset: number, revision?: string): Promise<FavoriteDropPage> {
    const response = await this.deps.query({Hotlist: {offset, len: 50, expected_revision: revision}});
    if (typeof response === "string" || !("Hotlist" in response)) throw new Error("Favorites could not be loaded. Try again.");
    const page = response.Hotlist;
    const rows: FavoriteDropRow[] = page.entries.slice(0, 50).map(entry => {
      const destination = entry.destination ?? null;
      return {entry, destination, reason: destination == null
        ? "Destination data is unavailable. Restart Quickthorn with the matching core and try again."
        : destinationRefusal(destination)};
    });
    return {offset: page.offset, total: page.total, revision: page.revision, groups: page.groups, rows};
  }
  async #load(offset: number, direction = 0): Promise<void> {
    if (!this.state.open || this.state.loading) return;
    const prepared = offset === 0 && this.#prepared?.epoch === this.#epoch ? this.#prepared.page : null;
    this.#prepared = null;
    const epoch = ++this.#epoch;
    const current = () => epoch === this.#epoch && this.state.open;
    this.#publish({...this.state, loading: true});
    try {
      const page = await (prepared ?? this.#readPage(offset, this.state.revision));
      if (!current()) return;
      this.#publish({...this.state, ...page, loading: false});
      if (this.#scroller != null && direction !== 0) this.#scroller.scrollTop = direction > 0 ? 0 : this.#scroller.scrollHeight;
      this.#feedback(); this.#updateEdge(); this.#rehit();
    } catch (error) {
      if (current()) { this.finish(); this.deps.message(String(error)); }
    }
  }
  #close(): void {
    this.#epoch++; this.#prepared = null; this.#stopEdge(); this.#target = null; this.#gesture = null;
    this.#publish(emptyFavoriteDropMenu()); this.deps.feedback(null);
  }
  finish(): void { this.#hover.finish(); this.#close(); }
}
