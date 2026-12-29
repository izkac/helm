/**
 * Keyboard ownership for a pane that shows the Network list or a server's
 * shares instead of files.
 *
 * Such a pane has no file rows, so the shell's key route used to send arrows,
 * Enter and Backspace to core, which answered "this action requires a file
 * route", and nothing ever focused the list (review 2026-11-19, NW3). The
 * list now claims its own navigation keys, wherever focus was when the pane
 * is the active one.
 */
import type { PaneSide } from "../generated/api";

export type CatalogueKeyAction = "down" | "up" | "first" | "last" | "activate" | "back";

interface KeyLike {
  key: string;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  metaKey?: boolean;
}

/** The list action a bare key means, or null when the list does not own it. */
export function catalogueKeyAction(event: KeyLike): CatalogueKeyAction | null {
  if (event.ctrlKey || event.altKey || event.shiftKey || event.metaKey === true) return null;
  switch (event.key) {
    case "ArrowDown": return "down";
    case "ArrowUp": return "up";
    case "Home": return "first";
    case "End": return "last";
    case "Enter": return "activate";
    case "Backspace": return "back";
    default: return null;
  }
}

/** Where the cursor lands for a movement, given the visible ids in order. */
export function moveCatalogueKeyCursor(
  ids: readonly string[],
  current: string | null,
  action: "down" | "up" | "first" | "last",
): string | null {
  if (ids.length === 0) return null;
  const index = current == null ? -1 : ids.indexOf(current);
  if (action === "first") return ids[0] ?? null;
  if (action === "last") return ids[ids.length - 1] ?? null;
  // No cursor yet: the first key puts it on the first row, like a file pane.
  if (index < 0) return ids[0] ?? null;
  const next = action === "down" ? index + 1 : index - 1;
  return ids[Math.min(ids.length - 1, Math.max(0, next))] ?? null;
}

interface CatalogueKeyOwner {
  /** Run the action; the owner moves its cursor and focuses the row. */
  run: (action: CatalogueKeyAction) => void;
  /** Put DOM focus on the cursor row (or the list when it is empty). */
  focus: () => void;
}

const owners: Partial<Record<PaneSide, CatalogueKeyOwner>> = {};

export function registerCatalogueKeys(side: PaneSide, owner: CatalogueKeyOwner): () => void {
  owners[side] = owner;
  return () => { if (owners[side] === owner) delete owners[side]; };
}

/** Hand a key to the pane's list. True when the list owned and handled it. */
export function routeCatalogueKey(side: PaneSide, event: KeyLike): boolean {
  const owner = owners[side];
  const action = catalogueKeyAction(event);
  if (owner == null || action == null) return false;
  owner.run(action);
  return true;
}

/** Focus the pane's list. False when that pane shows no list. */
export function focusCatalogue(side: PaneSide): boolean {
  const owner = owners[side];
  if (owner == null) return false;
  owner.focus();
  return true;
}
