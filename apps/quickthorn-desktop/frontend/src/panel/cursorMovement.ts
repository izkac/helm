/** A core-resolved cursor command normalized for held-key scheduling. */
export interface CursorMovementDispatch {
  id: string;
  args: Record<string, unknown> | undefined;
  direction?: 1 | -1;
  rows?: number;
  /** Keep grid arrow repeats distinct from linear page movement. */
  gridWidth?: number;
}

/** True when core resolved a command the held-key scheduler can combine. */
export function isCursorMovementCommand(id: string): boolean {
  return (
    id === "cursor.up" ||
    id === "cursor.down" ||
    id === "cursor.page_up" ||
    id === "cursor.page_down" ||
    id === "cursor.first" ||
    id === "cursor.last"
  );
}

/** Normalize one core-resolved cursor command for the movement queue. */
export function cursorMovementDispatch(
  id: string,
  args: Record<string, unknown> | undefined,
  /** Entries one Up/Down moves: the grid width in Thumbnails view. */
  step = 1,
): CursorMovementDispatch | null {
  if (id === "cursor.up" || id === "cursor.down") {
    return {
      id,
      args,
      direction: id === "cursor.down" ? 1 : -1,
      rows: step,
      ...(step > 1 ? { gridWidth: step } : {}),
    };
  }
  if (id === "cursor.page_up" || id === "cursor.page_down") {
    return {
      id,
      args,
      direction: id === "cursor.page_down" ? 1 : -1,
      rows: normalizedPageRows(args),
    };
  }
  if (id === "cursor.first" || id === "cursor.last") {
    return { id, args };
  }
  return null;
}

/** Command used for one combined relative movement run. */
export function combinedCursorMovementCommand(direction: 1 | -1): string {
  return direction === 1 ? "cursor.page_down" : "cursor.page_up";
}

function normalizedPageRows(args: Record<string, unknown> | undefined): number {
  const rows = args?.rows;
  return typeof rows === "number" && Number.isFinite(rows) && rows >= 0
    ? Math.floor(rows)
    : 1;
}
