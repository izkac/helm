import type { FileDestination, PaneSide } from "../generated/api";

export const QUICKTHORN_DRAG_MIME = "application/x-quickthorn-internal";

export interface DragSource {
  pane: PaneSide;
  tab: number;
  index: number;
  generation: number;
}

export interface DragDropState {
  source: DragSource | null;
}

export interface DropRequest {
  pane: PaneSide;
  tab: number;
  types: readonly string[];
  ctrlKey: boolean;
  shiftKey: boolean;
  /** The drop-time target under the pointer (child row or pane folder). */
  destination?: FileDestination;
}

export interface DragOperation {
  sourcePane: PaneSide;
  sourceTab: number;
  sourceIndex: number;
  sourceGeneration: number;
  destinationPane: PaneSide;
  destinationTab: number;
  effect: "copy" | "move";
  /** Omitted: core falls back to the other pane's folder (F5/F6 meaning). */
  destination?: FileDestination;
}

export type DragTerminal = "drop" | "end" | "cancel" | "refuse" | "failure";

export function emptyDragState(): DragDropState {
  return { source: null };
}

export function beginDrag(_state: DragDropState, source: DragSource): DragDropState {
  return { source: { ...source } };
}

export function decideDrop(state: DragDropState, request: DropRequest): DragOperation | null {
  const source = state.source;
  if (
    source === null
    || !request.types.includes(QUICKTHORN_DRAG_MIME)
    || source.pane === request.pane
    || !validIdentity(source.tab)
    || !validIdentity(request.tab)
    || !Number.isSafeInteger(source.index)
    || source.index < 0
    || !validIdentity(source.generation)
    || (request.destination != null
      && (request.destination.pane !== request.pane || request.destination.tab !== request.tab))
  ) {
    return null;
  }

  return {
    sourcePane: source.pane,
    sourceTab: source.tab,
    sourceIndex: source.index,
    sourceGeneration: source.generation,
    destinationPane: request.pane,
    destinationTab: request.tab,
    effect: request.ctrlKey || !request.shiftKey ? "copy" : "move",
    ...(request.destination == null ? {} : { destination: request.destination }),
  };
}

export function clearDrag(_state: DragDropState, _terminal: DragTerminal): DragDropState {
  return emptyDragState();
}

function validIdentity(value: number): boolean {
  return Number.isSafeInteger(value) && value >= 0;
}
