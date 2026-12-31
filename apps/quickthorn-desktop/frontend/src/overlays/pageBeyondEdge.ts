export type PageDirection = "up" | "down" | "left" | "right";

const DIRECTIONS: Record<string, PageDirection> = {
  PageUp: "up",
  PageDown: "down",
  ArrowLeft: "left",
  ArrowRight: "right",
};

/**
 * Previews that load one slice at a time (tables, Git diffs): which
 * neighbouring slice a key asks for. Null while `scroller` can still scroll
 * that way natively, and on key repeat, so a held key stops at the edge.
 */
export function pageBeyondEdge(event: KeyboardEvent, scroller: HTMLElement): PageDirection | null {
  if (event.repeat || event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return null;
  const direction = DIRECTIONS[event.key];
  if (direction == null) return null;
  const { scrollTop, scrollLeft, clientHeight, clientWidth, scrollHeight, scrollWidth } = scroller;
  const atEdge = {
    up: scrollTop <= 0,
    down: scrollTop + clientHeight >= scrollHeight - 1,
    left: scrollLeft <= 0,
    right: scrollLeft + clientWidth >= scrollWidth - 1,
  }[direction];
  return atEdge ? direction : null;
}
