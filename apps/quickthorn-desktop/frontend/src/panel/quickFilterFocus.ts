import type { PaneSide } from "../generated/api";

type FocusTarget = { focus: (seed?: string) => void };
type Getter = () => FocusTarget | undefined;
const inputs: Partial<Record<PaneSide, Getter>> = {};

export function registerQuickFilter(side: PaneSide, get: Getter): () => void {
  inputs[side] = get;
  return () => { if (inputs[side] === get) delete inputs[side]; };
}

export function focusQuickFilter(side: PaneSide, seed?: string): boolean {
  const target = inputs[side]?.();
  if (target == null) return false;
  target.focus(seed);
  return true;
}
