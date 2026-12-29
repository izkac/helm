import type { FileDestination } from "../generated/api";

export type FavoriteDropTarget = {kind: "control"} | {kind: "favorite"; id: string} | {kind: "menu"};
export type ShellDropTarget = FavoriteDropTarget | {kind: "pane"; destination: FileDestination};

/** Both drag lanes resolve the same rendered element, before pane hit testing. */
export function resolveDropTarget(element: Element | null, pane: (element: Element) => FileDestination | null): ShellDropTarget | null {
  if (element == null) return null;
  const entry = element.closest<HTMLElement>("[data-favorite-entry]");
  if (entry?.dataset.favoriteEntry) return {kind: "favorite", id: entry.dataset.favoriteEntry};
  if (element.closest('[data-favorite-drop="control"]')) return {kind: "control"};
  if (element.closest('[data-favorite-drop="menu"]')) return {kind: "menu"};
  const destination = pane(element);
  return destination == null ? null : {kind: "pane", destination};
}

/** Timers own a gesture and its uninterrupted control boundary, not motion count. */
export class FavoriteDropHover {
  #gesture: number | null = null;
  #boundary = false;
  #open = false;
  #spring: ReturnType<typeof setTimeout> | undefined;
  #close: ReturnType<typeof setTimeout> | undefined;
  constructor(private readonly deps: {open: () => void; close: () => void}) {}
  over(gesture: number, target: ShellDropTarget | null): void {
    if (this.#gesture !== gesture) { this.finish(); this.#gesture = gesture; }
    const inside = target != null && target.kind !== "pane";
    if (inside) { clearTimeout(this.#close); this.#close = undefined; }
    if (target?.kind === "control") {
      if (!this.#open && !this.#boundary) this.#spring = setTimeout(() => {
        this.#spring = undefined; this.#open = true; this.deps.open();
      }, 600);
      this.#boundary = true;
    } else {
      this.#boundary = false; clearTimeout(this.#spring); this.#spring = undefined;
    }
    if (!inside && this.#open && this.#close == null) this.#close = setTimeout(() => this.finish(), 400);
  }
  finish(): void {
    clearTimeout(this.#spring); clearTimeout(this.#close);
    this.#spring = undefined; this.#close = undefined; this.#gesture = null; this.#boundary = false;
    if (this.#open) { this.#open = false; this.deps.close(); }
  }
}

export function favoriteEdge(y: number, bounds: {top: number; bottom: number}): -1 | 0 | 1 {
  if (y < bounds.top || y > bounds.bottom) return 0;
  if (y < bounds.top + 24) return -1;
  if (y > bounds.bottom - 24) return 1;
  return 0;
}
