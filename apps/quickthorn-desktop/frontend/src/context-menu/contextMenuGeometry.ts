export interface Point {
  x: number;
  y: number;
}

export interface Size {
  width: number;
  height: number;
}

export interface ContextMenuGeometry {
  anchor: Point;
  menu: Size;
  viewport: Size;
  inset: number;
}

export interface FixedPosition {
  left: number;
  top: number;
}

function clampCoordinate(value: number, inset: number, farEdge: number): number {
  return Math.min(Math.max(value, inset), Math.max(inset, farEdge));
}

/** Place the measured fixed-position popup inside the viewport inset. */
export function clampContextMenuPosition({
  anchor,
  menu,
  viewport,
  inset,
}: ContextMenuGeometry): FixedPosition {
  return {
    left: clampCoordinate(anchor.x, inset, viewport.width - inset - menu.width),
    top: clampCoordinate(anchor.y, inset, viewport.height - inset - menu.height),
  };
}

export type ContextMenuViewportEvent = "resize" | "scroll";
export type ContextMenuViewportAction = "reposition" | "dismiss";

/** Resize gets fresh geometry; scrolling invalidates the row-relative anchor. */
export function contextMenuViewportAction(
  event: ContextMenuViewportEvent,
): ContextMenuViewportAction {
  return event === "resize" ? "reposition" : "dismiss";
}
