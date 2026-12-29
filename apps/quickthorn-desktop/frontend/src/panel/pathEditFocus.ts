import type { PaneSide } from "../generated/api";

/**
 * `ui.path_edit_open` (Ctrl+L, UX-09) reaches the pane that owns the
 * breadcrumb bar, the same way `ui.quick_filter_open` reaches its filter.
 */
type Opener = () => void;
const openers: Partial<Record<PaneSide, Opener>> = {};

export function registerPathEdit(side: PaneSide, open: Opener): () => void {
  openers[side] = open;
  return () => { if (openers[side] === open) delete openers[side]; };
}

export function openPathEdit(side: PaneSide): boolean {
  const open = openers[side];
  if (open == null) return false;
  open();
  return true;
}
